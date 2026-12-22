import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { start, until } from "./app.mjs";

const MARKUP = "<b>não</b> é &amp; <span foreground='red'>marcação</span>";

function write(file, content, mode) {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, content, { mode });
}

function skill(folder, name, description = `Descrição de ${name}`) {
  write(path.join(folder, name, "SKILL.md"), `---\nname: ${name}\ndescription: ${description}\n---\n`);
}

function plugin(id, scope, enabled, installPath) {
  return { id, version: "1.2.3", scope, enabled, installPath };
}

/** Pastas do Claude e de um repositório, com um item de cada escopo. */
function createFixtures(dir) {
  const config = path.join(dir, "claude");
  skill(path.join(config, "skills"), "pessoal-um", MARKUP);
  skill(path.join(config, "skills"), "pessoal-longa", `>\n${"  Texto comprido.\n".repeat(40)}`);
  write(path.join(config, "skills/quebrada/SKILL.md"), "sem cabeçalho");
  skill(path.join(config, "skills/synced/conta-ficticia"), "da-conta");
  skill(path.join(dir, "repo/.claude/skills"), "da-raiz");
  skill(path.join(dir, "repo/sub/.claude/skills"), "da-pasta");
  skill(path.join(dir, ".claude/skills"), "fora-do-repo");
  mkdirSync(path.join(dir, "repo/.git"));
  const plugins = path.join(config, "plugins/cache");
  skill(path.join(plugins, "ativo/skills"), "do-plugin-ativo");
  skill(path.join(plugins, "parado/skills"), "do-plugin-parado");
  const list = [
    plugin("ativo@loja", "user", true, path.join(plugins, "ativo")),
    plugin("parado@loja", "project", false, path.join(plugins, "parado")),
    { ...plugin("<i>da-conta</i>@synced", "synced", true, ""), version: "unknown", notes: [MARKUP] },
  ];
  write(path.join(dir, "plugins.json"), JSON.stringify(list));
}

/** Registra a pasta e os argumentos de cada chamada e responde conforme o arquivo `modo`. */
const FAKE_CLAUDE = `#!/bin/sh
echo "$PWD|$*" >> "$HOME/chamadas"
case "$(cat "$HOME/modo" 2>/dev/null)" in
  falha) echo "erro <b>simulado</b>" >&2; exit 3 ;;
  invalido) echo "isto não é JSON" ;;
  lento) until [ -e "$HOME/liberado" ]; do sleep 0.1; done; cat "$HOME/plugins.json" ;;
  *) cat "$HOME/plugins.json" ;;
esac
`;

/** Resumo de todos os arquivos de uma pasta. */
function digest(dir) {
  const hash = createHash("sha1");
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    const file = path.join(entry.parentPath, entry.name);
    hash.update(file);
    if (entry.isFile()) hash.update(readFileSync(file));
  }
  return hash.digest("hex");
}

/** Só as duas listas: o cursor do campo de busca pisca. */
const LISTS = { x: 27, y: 133, width: 874, height: 400 };

function helpers(app) {
  const { page } = app;
  const lists = async () => (await page.screenshot({ clip: LISTS })).toString("base64");
  /** Compara com folga: o Broadway redesenha o mesmo texto com cores quase iguais. */
  const same = async (a, b) => {
    if (a === b) return true;
    return page.evaluate(async (images) => {
      const [first, second] = await Promise.all(
        images.map(async (image) => {
          const response = await fetch(`data:image/png;base64,${image}`);
          const bitmap = await createImageBitmap(await response.blob());
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
          canvas.drawImage(bitmap, 0, 0);
          return canvas.getImageData(0, 0, bitmap.width, bitmap.height).data;
        }),
      );
      return first.every((value, index) => Math.abs(value - second[index]) <= 8);
    }, [a, b]);
  };
  /** Espera as listas pararem de mudar e devolve a imagem delas. */
  const settled = async () => {
    let last = await lists();
    let equal = 0;
    await until("listas estáveis", async () => {
      const now = await lists();
      equal = (await same(now, last)) ? equal + 1 : 0;
      last = now;
      return equal === 6;
    });
    return last;
  };
  const surfaces = (expected) =>
    until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
  const changed = (what, from) => until(what, async () => !(await same(await lists(), from)));
  const shows = (what, image) => until(what, async () => same(await lists(), image));
  return { settled, surfaces, changed, shows };
}

describe("painel de skills e plugins", () => {
  let app, keyboard, mouse, ui, original, config;
  const calls = () => app.read("chamadas").split("\n").filter(Boolean);
  const mode = (value) => writeFileSync(path.join(app.dir, "modo"), value);
  /** Atualiza as listas e espera o Claude ser consultado mais uma vez. */
  const refresh = async (press) => {
    const count = calls().length;
    await press();
    await until("nova consulta ao Claude", () => calls().length === count + 1);
  };

  before(async () => {
    app = await start({
      prepare(dir, env) {
        createFixtures(dir);
        write(path.join(dir, "bin/claude"), FAKE_CLAUDE, 0o755);
        env.PATH = `${dir}/bin:${env.PATH}`;
      },
    });
    ({ keyboard, mouse } = app.page);
    ui = helpers(app);
    config = digest(path.join(app.dir, "claude"));
  });
  after(() => app?.stop());

  // Cada etapa parte do ponto em que a anterior parou.
  let broken = false;
  const step = (title, run) =>
    test(title, async (context) => {
      if (broken) return context.skip("uma etapa anterior falhou");
      try {
        await run();
      } catch (error) {
        broken = true;
        await app.screenshot("skills-etapa-com-erro");
        throw error;
      }
    });

  step("abre por atalho e consulta o Claude na pasta do terminal", async () => {
    await until("prompt", () => app.screen(app.sessions()[0]));
    const folder = path.join(app.dir, "repo/sub");
    await keyboard.type(`cd ${folder}\n`);
    await until("pasta atual", () => app.tmux("display", "-p", "#{pane_current_path}") === folder);
    await keyboard.press("Control+Shift+K");
    await ui.surfaces(2);
    await until("consulta ao Claude", () => calls().length === 1);
    assert.deepEqual(calls(), [`${folder}|plugin list --json`]);
    original = await ui.settled();
    await app.screenshot("skills-lista");
  });

  step("filtra por nome", async () => {
    await keyboard.type("PLUGIN-ATIVO");
    await ui.changed("lista filtrada", original);
    const one = await ui.settled();
    await app.screenshot("skills-filtro-nome");
    await keyboard.type("-nada");
    await ui.changed("lista vazia", one);
    await keyboard.press("Control+A");
    await keyboard.press("Backspace");
    await ui.shows("lista completa", original);
  });

  step("filtra por escopo com o teclado, e Esc fecha só o menu", async () => {
    await keyboard.press("Tab");
    await keyboard.press("Space");
    await ui.surfaces(3);
    await keyboard.press("Escape");
    await ui.surfaces(2);
    await ui.shows("lista sem mudança", original);

    await keyboard.press("Space");
    await ui.surfaces(3);
    for (const key of ["ArrowDown", "ArrowDown", "Enter"]) await keyboard.press(key);
    await ui.surfaces(2);
    await ui.changed("lista filtrada", original);
    await ui.settled();
    await app.screenshot("skills-filtro-projeto");

    await keyboard.press("Space");
    await ui.surfaces(3);
    for (const key of ["ArrowUp", "ArrowUp", "Enter"]) await keyboard.press(key);
    await ui.surfaces(2);
    await ui.shows("lista completa", original);
  });

  step("mostra a descrição inteira com Enter", async () => {
    await keyboard.press("Shift+Tab");
    await keyboard.type("longa");
    await ui.changed("lista filtrada", original);
    // Escopo, atualizar e lista.
    for (const key of ["Tab", "Tab", "Tab"]) await keyboard.press(key);
    const short = await ui.settled();
    await keyboard.press("Enter");
    await ui.changed("descrição inteira", short);
    await ui.settled();
    await app.screenshot("skills-descricao");
    for (const key of ["Shift+Tab", "Shift+Tab", "Shift+Tab"]) await keyboard.press(key);
    await keyboard.press("Control+A");
    await keyboard.press("Backspace");
  });

  step("atualiza sem reiniciar, por teclado e por botão", async () => {
    await refresh(() => keyboard.press("F5"));
    await ui.shows("listas recriadas", original);

    const added = path.join(app.dir, "repo/.claude/skills");
    skill(added, "a-nova");
    await refresh(() => mouse.click(884, 80));
    await ui.changed("skill nova", original);
    await ui.settled();
    await app.screenshot("skills-atualizada");
    rmSync(path.join(added, "a-nova"), { recursive: true });
    await refresh(() => keyboard.press("F5"));
    await ui.shows("skill removida", original);
  });

  step("uma falha do Claude não esconde as demais skills", async () => {
    let last = original;
    for (const value of ["falha", "invalido"]) {
      mode(value);
      await refresh(() => keyboard.press("F5"));
      await ui.changed(`aviso de ${value}`, last);
      last = await ui.settled();
      await app.screenshot(`skills-${value}`);
    }
  });

  step("um Claude lento não trava o painel", async () => {
    mode("lento");
    await refresh(() => keyboard.press("F5"));
    const waiting = await ui.settled();
    await app.screenshot("skills-lento");
    await keyboard.type("raiz");
    await ui.changed("filtro durante a espera", waiting);
    await keyboard.press("Control+A");
    await keyboard.press("Backspace");
    writeFileSync(path.join(app.dir, "liberado"), "");
    await ui.shows("lista completa", original);
  });

  step("Esc fecha e devolve o foco ao terminal", async () => {
    const [id] = app.sessions();
    await keyboard.press("Escape");
    await ui.surfaces(1);
    assert.equal(await app.typeAndFind("pelabusca"), id);

    // Aberto pelo botão e com o foco fora do campo de busca.
    await mouse.click(178, 74);
    await ui.surfaces(2);
    await keyboard.press("Tab");
    await keyboard.press("Escape");
    await ui.surfaces(1);
    assert.equal(await app.typeAndFind("pelobotao"), id);
  });

  step("não altera a pasta do Claude nem gera avisos do GTK", () => {
    assert.equal(digest(path.join(app.dir, "claude")), config);
    assert.deepEqual(app.warnings(), []);
  });
});

test("sem o Claude, o painel explica o motivo e o terminal funciona", async () => {
  const app = await start({
    prepare(dir, env) {
      createFixtures(dir);
      const dirs = env.PATH.split(":").filter((item) => !existsSync(path.join(item, "claude")));
      env.PATH = dirs.join(":");
    },
  });
  try {
    const ui = helpers(app);
    await until("prompt", () => app.screen(app.sessions()[0]));
    await app.page.keyboard.press("Control+Shift+K");
    await ui.surfaces(2);
    await ui.settled();
    await app.screenshot("skills-sem-claude");
    await app.page.keyboard.press("Escape");
    await ui.surfaces(1);
    assert.equal(await app.typeAndFind("funciona"), app.sessions()[0]);
    assert.deepEqual(app.warnings(), []);
  } finally {
    await app.stop();
  }
});
