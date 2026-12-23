import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { startApi } from "./api.mjs";
import { row, start, until } from "./app.mjs";
import { CLAUDE, agents, prepareClaude } from "./claude.mjs";

describe("contexto dos agentes Claude", { skip: !CLAUDE && "sem o Claude instalado" }, () => {
  let api, app, ui, keyboard, mouse;
  let one, two;
  const context = (id) => ui.record(id).context?.[1];
  const reading = (id) => context(id)?.reading;
  const clip = async (y, height) => (await app.page.screenshot({ clip: { x: 14, y, width: 206, height } })).toString("base64");
  // A linha do primeiro terminal e os detalhes, no pé da barra lateral.
  const line = () => clip(104, 46);
  const details = () => clip(540, 140);
  const settle = async (read) => {
    let last;
    return until("tela parada", async () => {
      const now = await read();
      if (now === last) return now;
      last = now;
      await sleep(250);
    });
  };
  /** Ocupa `tokens` do contexto e espera a leitura chegar. */
  const spend = async (id, tokens) => {
    await ui.say(id, `gaste ${tokens} tokens`);
    await until(`${tokens} tokens`, () => reading(id)?.tokens === tokens);
    await until("parado", () => ui.isIdle(id));
    return reading(id).percent;
  };
  const command = async (id, text) => {
    await ui.type(id, text);
    // O primeiro Enter pode só escolher o comando na lista de sugestões.
    await sleep(300);
  };

  let broken = false;
  const step = (title, run) =>
    test(title, async (test) => {
      if (broken) return test.skip("uma etapa anterior falhou");
      try {
        await run();
      } catch (error) {
        broken = true;
        await app.screenshot("contexto-falha");
        console.error(app.sessions().map((id) => `${app.screen(id).trim()}\n${JSON.stringify(ui.record(id))}`).join("\n"));
        throw error;
      }
    });

  before(async () => {
    api = await startApi();
    app = await start({ prepare: prepareClaude(api) });
    ui = agents(app);
    ({ keyboard, mouse } = app.page);
    [one] = app.sessions();
    await mouse.click(600, 400);
  });
  after(async () => {
    await app?.stop();
    api?.stop();
  });

  let settings, empty, limit;
  step("sem resposta ainda, o valor não está disponível", async () => {
    settings = app.read("claude/settings.json");
    const shell = await settle(details);
    await ui.open(one);
    await until("statusline", () => context(one));
    assert.equal(reading(one), null);
    assert.notEqual(await settle(details), shell, "os detalhes aparecem");
    empty = await settle(line);
    // Sem statusline do usuário, a do programa não ocupa nenhuma linha.
    assert.match(app.screen(one), /─\n❯[^\n]*\n─+\n+ +⏸ manual mode on/);
    await app.screenshot("contexto-sem-leitura");
  });

  step("cada resposta atualiza o percentual e os detalhes", async () => {
    const percent = await spend(one, 80_000);
    // O Claude calcula sobre o limite da compactação automática.
    limit = 80_000 / percent * 100;
    const { window, model, folder } = context(one);
    assert.ok(window >= 200_000 && model);
    assert.equal(folder, path.join(app.dir, "projeto"));
    const [first, area] = [await settle(line), await settle(details)];
    assert.notEqual(first, empty);
    await app.screenshot("contexto-normal");

    await command(one, "/rename minha <b>conversa</b>");
    await until("nome", () => context(one).name === "minha <b>conversa</b>");
    await until("nome nos detalhes", async () => (await details()) !== area);
    assert.ok((await spend(one, 120_000)) > percent);
    await until("linha nova", async () => (await line()) !== first);
  });

  step("a partir de 80% há destaque", async () => {
    // Amarelo de "contexto alto", que só existe na etiqueta.
    const highlighted = () =>
      app.page.screenshot({ clip: { x: 14, y: 104, width: 206, height: 46 } }).then((png) =>
        app.page.evaluate(async (data) => {
          const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
          const canvas = new OffscreenCanvas(image.width, image.height).getContext("2d");
          canvas.drawImage(image, 0, 0);
          const { data: bytes } = canvas.getImageData(0, 0, image.width, image.height);
          const colors = {};
          for (let i = 0; i < bytes.length; i += 4) {
            const color = bytes.slice(i, i + 3).join();
            colors[color] = (colors[color] ?? 0) + 1;
          }
          return colors;
        }, png.toString("base64")),
      );
    const count = async (color) => (await highlighted())[color] ?? 0;
    assert.equal(await spend(one, Math.round(limit * 0.785)), 79);
    await settle(line);
    const normal = await highlighted();
    assert.equal(await spend(one, Math.round(limit * 0.80)), 80);
    await settle(line);
    const [tag] = Object.entries(await highlighted())
      .filter(([color]) => !normal[color])
      .sort(([, a], [, b]) => b - a);
    assert.ok(tag[1] > 500, "a etiqueta é uma área cheia");
    await app.screenshot("contexto-alto");
    assert.ok((await count(tag[0])) > 500);
  });

  step("depois de compactar, o valor antigo não volta", async () => {
    const high = await settle(line);
    const old = reading(one);
    await command(one, "/compact");
    await until("compactado", () => app.screen(one).includes("Compacted"), 20_000);
    await until("sem leitura", () => reading(one) === null);
    await until("linha sem leitura", async () => (await line()) !== high);
    // Outra statusline, ainda sem resposta nova.
    await command(one, "/rename compactada");
    await until("nome", () => context(one).name === "compactada");
    assert.equal(reading(one), null);
    assert.equal(await settle(line), empty);
    assert.equal(ui.record(one).context[1].stale.tokens, old.tokens);
    assert.ok((await spend(one, 40_000)) < 20);
  });

  step("limpar e retomar mostram a conversa certa", async () => {
    const { session } = context(one);
    await command(one, "/clear");
    await until("conversa nova", () => context(one) && context(one).session !== session);
    assert.equal(reading(one), null);
    assert.equal(await settle(line), empty);
    await spend(one, 60_000);
    await command(one, "/rename outra");
    await until("nome", () => context(one).name === "outra");

    await command(one, "/resume compactada");
    await until("conversa retomada", () => context(one)?.session === session);
    assert.deepEqual([reading(one).tokens, context(one).name], [40_000, "compactada"]);
    await until("retomada na tela", () => app.screen(one).includes("gaste 40000"));

    await ui.leave(one);
    assert.equal(context(one), undefined);
    await ui.open(one, `claude --resume ${session}`);
    await until("retomada em outro processo", () => reading(one)?.tokens === 40_000);
    assert.equal(context(one).session, session);
    // Sem o Claude, os detalhes somem.
    const area = await settle(details);
    await ui.leave(one);
    await until("detalhes fora", async () => (await details()) !== area);
    assert.equal(app.read("claude/settings.json"), settings);
  });

  /** Parte da tela abaixo do campo de mensagem, com as cores. */
  const footer = (id) => {
    const screen = app.tmux("capture-pane", "-p", "-e", "-t", `=${id}:`).split("\n");
    return screen.slice(screen.findLastIndex((text) => text.includes("───")) + 1).join("\n").trimEnd();
  };
  const statusLine = (tag, end = "") => ({
    type: "command",
    command: `cat > ${app.dir}/entrada-${tag}; printf '\\033[32mverde ${tag}\\033[0m\\nsegunda '\\''linha'\\''\\n'${end}`,
  });
  /** O que não depende da hora nem da conversa. */
  const input = (tag) => {
    const { session_id, transcript_path, cost, ...rest } = JSON.parse(app.read(`entrada-${tag}`));
    assert.ok(session_id && transcript_path && cost);
    return rest;
  };
  /** Abre o Claude com e sem o programa no meio e exige o mesmo resultado. */
  const compare = async (tag, args = "") => {
    const seen = [];
    for (const name of ["command claude", "claude"]) {
      await until("prompt", () => ui.shell(two).length >= 7 && !ui.shell(two)[1]);
      app.tmux("send-keys", "-t", `=${two}:`, "-l", `clear; cd ${app.dir}/projeto; ${name} ${args}`);
      app.tmux("send-keys", "-t", `=${two}:`, "Enter");
      await until("Claude aberto", () => /manual mode on/.test(app.screen(two)), 20_000);
      if (tag) await until(`statusline ${tag}`, () => app.screen(two).includes(`verde ${tag}`));
      await sleep(600);
      seen.push([footer(two), tag && input(tag)]);
      if (name === "claude") await until("leitura", () => context(two));
      ui.send(two, "C-d");
      ui.send(two, "C-d");
      await until("Claude fechado", () => !ui.shell(two)[1]);
    }
    assert.deepEqual(seen[1], seen[0]);
    return seen[1][0];
  };

  step("a statusline do usuário continua igual", async () => {
    await keyboard.press("Control+Shift+T");
    two = await until("terminal novo", () => app.sessions().find((id) => id !== one));
    const user = { ...JSON.parse(settings), statusLine: { ...statusLine("usuario"), padding: 4 } };
    const write = (file, content) => writeFileSync(path.join(app.dir, file), JSON.stringify(content));
    write("claude/settings.json", user);
    const shown = await compare("usuario");
    assert.match(shown, /\n? {6}.*verde usuario/);
    assert.match(shown, /segunda 'linha'/);

    mkdirSync(path.join(app.dir, "projeto/.claude"));
    write("projeto/.claude/settings.json", { statusLine: statusLine("projeto") });
    await compare("projeto");
    await compare("usuario", "--setting-sources user");
    write("projeto/.claude/settings.local.json", { statusLine: statusLine("local") });
    await compare("local");
    write("opcao.json", { statusLine: { ...statusLine("opcao"), padding: 1 } });
    await compare("opcao", `--settings ${app.dir}/opcao.json`);

    // Com um código de erro, o Claude não mostra a saída.
    write("falha.json", { statusLine: statusLine("falha", "; exit 3") });
    assert.doesNotMatch(await compare("", `--settings ${app.dir}/falha.json`), /verde/);
    assert.ok(input("falha"));
    assert.equal(app.read("claude/settings.json"), JSON.stringify(user));

    // Trocar a statusline com o Claude aberto também vale.
    await ui.open(two);
    await until("local", () => app.screen(two).includes("verde local"));
    write("projeto/.claude/settings.local.json", { statusLine: statusLine("trocada") });
    await spend(two, 100_000);
    await until("statusline trocada", () => app.screen(two).includes("verde trocada"));
    await app.screenshot("contexto-statusline-usuario");
  });

  step("os detalhes seguem o terminal aberto", async () => {
    await ui.open(one);
    await spend(one, 20_000);
    const second = await settle(details);
    await mouse.click(...row(0));
    await until("detalhes do outro", async () => (await details()) !== second);
    await app.screenshot("contexto-dois");
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
