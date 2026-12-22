import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, afterEach, before, describe, test } from "node:test";
import { start, until } from "./app.mjs";

const WINDOW_CLOSE = [994, 31];
const TITLE = [500, 25];
const TERMINAL = [600, 400];
// Sem o cronômetro, que fica à direita dos nomes e muda a cada segundo.
const NAMES = { x: 14, y: 100, width: 130, height: 550 };
const DATA = "data/surubash";

function claudePath() {
  try {
    return execFileSync("sh", ["-c", "command -v claude"], { encoding: "utf8" }).trim();
  } catch {
    return "";
  }
}

describe("terminais vivos com o programa fechado", () => {
  let app, keyboard, mouse;
  const count = (expected) =>
    until(`${expected} terminais`, () => app.sessions().length === expected);
  const surfaces = (expected) =>
    until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
  const clients = () => app.tmux("list-clients").split("\n").filter(Boolean).length;
  const state = () => JSON.parse(app.read(`${DATA}/state.json`));
  const names = () => state().terminals.map(({ name }) => name);
  const ids = () => state().terminals.map(({ id }) => id);
  const lines = (file) => app.read(file).split("\n").length;
  const advances = async (file) => {
    const before = lines(file);
    await until(`${file} avançando`, () => lines(file) > before + 5);
  };

  const rename = async (name) => {
    await keyboard.press("Control+Shift+R");
    await surfaces(2);
    await keyboard.type(name);
    await keyboard.press("Enter");
    await surfaces(1);
    await until(`nome ${name} salvo`, () => names().includes(name));
  };
  const closeWindow = async () => {
    await mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
    await until("clientes desconectados", () => clients() === 0);
  };
  const reopen = async () => {
    const expected = app.sessions().length || 1;
    await app.open();
    await until("terminais reconectados", () => clients() === expected);
    await until("janela visível", async () => (await app.surfaces()) >= 1);
  };
  /** Imagem dos nomes na barra lateral, depois de ela parar de mudar. */
  const sidebar = async () => {
    await mouse.move(...TERMINAL);
    let last;
    let equal = 0;
    return until("barra lateral estável", async () => {
      const image = (await app.page.screenshot({ clip: NAMES })).toString("base64");
      equal = image === last ? equal + 1 : 0;
      last = image;
      return equal === 5 && image;
    });
  };

  // Cada etapa parte do ponto em que a anterior parou.
  let broken = false;
  const step = (title, run, options = {}) =>
    test(title, options, async (context) => {
      if (broken) return context.skip("uma etapa anterior falhou");
      broken = true;
      await run();
      broken = false;
    });

  before(async () => {
    app = await start();
    ({ keyboard, mouse } = app.page);
  });
  afterEach(async () => {
    if (broken) await app.screenshot("persistencia-falha");
  });
  after(() => app?.stop());

  step("comando longo avança com o programa fechado", async () => {
    await count(1);
    await rename("contador");
    await keyboard.type(`while sleep 0.05; do date +%N >> ${app.dir}/contador; done\n`);
    await until("comando iniciado", () => lines("contador") > 3);

    await keyboard.press("Control+Shift+T");
    await count(2);
    await rename("historico");
    await keyboard.type("clear; seq -f 'linha-%g-fim' 1 150\n");
    await until("saída", () => app.screen(ids()[1]).includes("linha-150-fim"));

    await keyboard.press("Control+Shift+T");
    await count(3);
    await keyboard.press("Control+Tab");
    assert.deepEqual(names(), ["contador", "historico", "Terminal 1"]);

    await closeWindow();
    await advances("contador");
  });

  step("reabre com os mesmos nomes, ordem, tela e histórico", async () => {
    // A ordem vale pelo arquivo, e não pela criação das sessões no tmux.
    const saved = state();
    saved.terminals = [1, 0, 2].map((index) => saved.terminals[index]);
    writeFileSync(path.join(app.dir, DATA, "state.json"), JSON.stringify(saved));
    const [history, counter, idle] = saved.terminals.map(({ id }) => id);
    assert.deepEqual(app.sessions(), [counter, history, idle]);

    await reopen();
    assert.deepEqual(state(), saved);
    const image = await sidebar();
    await app.screenshot("persistencia-reaberto");
    await advances("contador");

    await mouse.move(...TERMINAL);
    const top = app.tmux("capture-pane", "-p", "-S", "-", "-t", `=${history}:`);
    assert.ok(top.startsWith("linha-1-fim"));
    assert.ok(!app.screen(history).includes("linha-1-fim"));
    const scroll = "#{&&:#{scroll_position},#{==:#{scroll_position},#{history_size}}}";
    await until("começo do histórico", async () => {
      // No Broadway, cada evento rola só 3 linhas.
      await mouse.wheel(0, -100);
      return app.tmux("display", "-p", "-t", `=${history}:`, scroll) === "1";
    });
    await sidebar();
    await app.screenshot("persistencia-rolagem");
    assert.equal(await app.typeAndFind("primeiro"), history);
    await keyboard.press("Control+Shift+Tab");
    assert.equal(await app.typeAndFind("ultimo"), idle);
    await keyboard.press("Control+Tab");

    await closeWindow();
    await reopen();
    assert.equal(await sidebar(), image);
    assert.deepEqual(state(), saved);
  });

  step("terminais sobrevivem ao SIGKILL no programa", async () => {
    const saved = state();
    const sessions = app.sessions();
    process.kill(app.pid(), "SIGKILL");
    await app.waitExit();
    await until("clientes desconectados", () => clients() === 0);
    assert.deepEqual(app.sessions(), sessions);
    await advances("contador");
    await reopen();
    assert.deepEqual(state(), saved);
    assert.equal(await app.typeAndFind("aposkill"), ids()[0]);
  });

  step("segunda execução só traz a janela existente", async () => {
    const pid = app.pid();
    const sessions = app.sessions();
    assert.equal(await app.openAgain(), 0);
    assert.equal(app.pid(), pid);
    assert.equal(await app.surfaces(), 1);
    assert.equal(clients(), 3);
    assert.deepEqual(app.sessions(), sessions);
    assert.equal(await app.typeAndFind("mesmajanela"), ids()[0]);
  });

  step("shell que termina com o programa fechado não reaparece", async () => {
    const [ended, ...rest] = ids();
    const history = `${DATA}/history/${ended}`;
    await until("histórico salvo", () => app.read(history), 15_000);
    await closeWindow();
    app.tmux("send-keys", "-t", `=${ended}:`, "C-c");
    app.tmux("send-keys", "-t", `=${ended}:`, "exit", "Enter");
    await count(2);
    await reopen();
    assert.deepEqual(ids(), rest);
    assert.deepEqual(state().lost, []);
    assert.equal(app.read(history), "");

    await keyboard.press("Control+Shift+T");
    await count(3);
    await until("terminal novo salvo", () => names().length === 3);
    assert.deepEqual(names(), ["contador", "Terminal 1", "Terminal 2"]);
    await app.screenshot("persistencia-nome-novo");
  });

  const claude = claudePath();
  const skip = claude ? false : "o Claude não está instalado";
  step("Claude continua utilizável", async () => {
    // Sem credenciais, o Claude para na escolha do tema, que já é interativa.
    const id = ids()[2];
    const selected = () => app.screen(id).match(/^\s*❯.*[a-z].*$/m)?.[0].trim();
    const width = () => Number(app.tmux("display", "-p", "-t", `=${id}:`, "#{pane_width}"));
    const ruler = () => app.screen(id).match(/^\s*[╌-]{20,}/m)?.[0].length ?? 0;
    await keyboard.type(
      `clear; DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 ${claude}\n`,
    );
    const first = await until("interface do Claude", selected, 20_000);
    const pid = app.tmux("list-panes", "-t", `=${id}:`, "-F", "#{pane_pid}");
    const child = () => execFileSync("pgrep", ["-P", pid], { encoding: "utf8" });
    const process = child();

    await closeWindow();
    await reopen();
    await keyboard.press("Control+Shift+Tab");
    await sidebar();
    await app.screenshot("persistencia-claude-antes");
    assert.equal(selected(), first);
    await keyboard.press("ArrowDown");
    const moved = await until("seta para baixo", () => selected() !== first && selected());
    await keyboard.press("ArrowUp");
    await until("seta para cima", () => selected() === first);

    // Maximizar muda o tamanho do terminal, e o Claude precisa se redesenhar.
    const [oldWidth, oldRuler] = [width(), ruler()];
    assert.ok(oldRuler > 0);
    await mouse.dblclick(...TITLE);
    await until("terminal mais largo", () => width() > oldWidth);
    await until("interface redesenhada", () => ruler() - oldRuler === width() - oldWidth);
    await keyboard.press("ArrowDown");
    await until("nova seleção", () => selected() === moved);
    await sidebar();
    await app.screenshot("persistencia-claude-depois");
    await mouse.dblclick(...TITLE);
    await until("tamanho original", () => width() === oldWidth);
    assert.equal(child(), process);
  }, { skip });

  step("arquivo ilegível não impede a abertura e é preservado", async () => {
    const sessions = app.sessions();
    await closeWindow();
    writeFileSync(path.join(app.dir, DATA, "state.json"), '{"terminals": [');
    await app.open();
    await surfaces(2);
    await app.screenshot("persistencia-ilegivel");
    await keyboard.press("Enter");
    await surfaces(1);
    assert.deepEqual(ids(), sessions);
    assert.deepEqual(names(), ["Terminal 1", "Terminal 2", "Terminal 3"]);
    const copies = readdirSync(path.join(app.dir, DATA)).filter((file) => file.includes("ilegivel"));
    assert.equal(copies.length, 1);
    assert.equal(app.read(`${DATA}/${copies[0]}`), '{"terminals": [');
    assert.equal(statSync(path.join(app.dir, DATA, "state.json")).mode & 0o777, 0o600);
  });

  step("servidor perdido não apaga registros nem histórico", async () => {
    const before = state().terminals;
    const histories = () => before.filter(({ id }) => app.read(`${DATA}/history/${id}`)).length;
    await until("históricos salvos", () => histories() === 3, 15_000);
    await closeWindow();
    app.tmux("kill-server");
    await count(0);
    await reopen();
    await count(1);
    assert.deepEqual(names(), ["Terminal 1"]);
    assert.deepEqual(state().lost, before);

    await closeWindow();
    await reopen();
    assert.deepEqual(state().lost, before);
    assert.equal(histories(), 3);

    // Com a janela aberta, o terminal também vira registro perdido.
    const [last] = state().terminals;
    app.tmux("kill-server");
    await until("terminal fora da lista", () => names().length === 0);
    assert.deepEqual(state().lost, [...before, last]);
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
