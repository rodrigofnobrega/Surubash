import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, readdirSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, afterEach, before, describe, test } from "node:test";
import { start, until } from "./app.mjs";

const WINDOW_CLOSE = [994, 31];
const DATA = "data/surubash";
const SEPARATOR = "── Terminal restaurado";

describe("terminais encerrados junto com a máquina", () => {
  let app, keyboard, mouse;
  const surfaces = (expected) =>
    until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
  const state = () => JSON.parse(app.read(`${DATA}/state.json`));
  const idOf = (name) => state().terminals.find((item) => item.name === name).id;
  const history = (id) => app.read(`${DATA}/history/${id}`);
  const all = (id) => app.tmux("capture-pane", "-pJ", "-S", "-", "-t", `=${id}:`);
  const folder = (id) => app.tmux("display", "-p", "-t", `=${id}:`, "#{pane_current_path}");
  const send = (id, line) => app.tmux("send-keys", "-t", `=${id}:`, line, "Enter");
  const separators = (id) => all(id).split(SEPARATOR).length - 1;

  const submitName = async (name) => {
    await surfaces(2);
    await keyboard.type(name);
    await keyboard.press("Enter");
    await surfaces(1);
  };
  const rename = async (name) => {
    await keyboard.press("Control+Shift+R");
    await submitName(name);
  };
  const newTerminal = async (name) => {
    const before = app.sessions().length;
    await keyboard.press("Control+Shift+T");
    await until("terminal novo", () => app.sessions().length === before + 1);
    await rename(name);
  };
  const closeWindow = async () => {
    await mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
  };
  /** O que o systemd faz com os terminais no fim da sessão do usuário. */
  const stopScopes = async () => {
    const scopes = app.sessions().map((id) => `surubash-${id}*.scope`);
    execFileSync("systemctl", ["--user", "stop", ...scopes]);
    await until("servidor encerrado", () => app.sessions().length === 0);
  };
  const reopen = async (count) => {
    await app.open();
    await until("terminais restaurados", () => app.sessions().length === count);
    const pending = () => readdirSync(path.join(app.dir, DATA, "restore"));
    await until("histórico no tmux", () => pending().length === 0);
  };

  let broken = false;
  const step = (title, run) =>
    test(title, async (context) => {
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
    if (broken) await app.screenshot("restaurar-falha");
  });
  after(() => app?.stop());

  step("voltam grupos, nomes, ordem, pasta e o que saiu com o programa fechado", async () => {
    mkdirSync(path.join(app.dir, "projeto ç"));
    await rename("contador");
    await newTerminal("solto");
    await keyboard.press("Control+Shift+G");
    await submitName("api");
    await keyboard.press("Control+Shift+L");
    await keyboard.press("ArrowDown");
    await newTerminal("servidor");
    await until("terminal no grupo", () => state().layout[2]?.group?.terminals.length === 1);
    const saved = state();
    const [counter, , server] = ["contador", "solto", "servidor"].map(idOf);

    await closeWindow();
    send(counter, `while sleep 0.1; do echo x >> ${app.dir}/voltas; done`);
    send(server, "cd 'projeto ç'; printf '\\033[32mverde\\033[0m\\n'; echo fecha''do");
    await until("saída salva", () => /\n(\x1b\[\d*m)?fechado/.test(history(server)), 30_000);
    await until("laço salvo", () => history(counter).includes("while sleep"), 30_000);
    await stopScopes();
    const rounds = app.read("voltas");
    assert.ok(rounds.length > 0);

    await reopen(3);
    assert.deepEqual(state(), { ...saved, lost: [] });
    assert.equal(folder(server), path.join(app.dir, "projeto ç"));
    assert.equal(folder(counter), app.dir);
    const [above, below] = all(server).split(SEPARATOR);
    assert.ok(above.includes("\nverde\nfechado"));
    assert.ok(!below.includes("fechado"));
    assert.ok(all(counter).includes("while sleep"));
    await keyboard.press("Control+Shift+Tab");
    assert.equal(await app.typeAndFind("digitado"), server);
    await app.screenshot("restaurar-reaberto");
    assert.equal(app.read("voltas"), rounds);
    for (const sub of ["history", "folder"]) {
      for (const file of readdirSync(path.join(app.dir, DATA, sub))) {
        const { mode } = statSync(path.join(app.dir, DATA, sub, file));
        assert.equal(mode & 0o777, 0o600);
      }
    }
  });

  step("voltam também se a sessão terminar com a janela aberta", async () => {
    const { layout, terminals } = state();
    await stopScopes();
    await until("terminais fora da lista", () => state().terminals.length === 0);
    assert.deepEqual(state(), { terminals: [], lost: terminals, layout });
    await app.page.reload();
    await surfaces(1);
    await closeWindow();
    await reopen(3);
    assert.deepEqual(state(), { terminals, lost: [], layout });
    // A segunda queda veio antes do primeiro salvamento: vale o que já estava salvo.
    assert.equal(separators(idOf("servidor")), 1);
  });

  step("uma queda logo após restaurar não perde o histórico", async () => {
    const id = idOf("servidor");
    const saved = state();
    await until("histórico salvo", () => history(id).includes(SEPARATOR), 30_000);
    await closeWindow();
    const crash = async () => {
      process.kill(Number(app.tmux("display", "-p", "#{pid}")), "SIGKILL");
      await until("servidor morto", () => app.sessions().length === 0);
    };
    await crash();
    const before = history(id);
    // Gravações interrompidas no meio.
    for (const file of ["state.json", `history/${id}`]) {
      writeFileSync(path.join(app.dir, DATA, `${file}.tmp`), '{"term');
    }
    await app.open();
    process.kill(app.pid(), "SIGKILL");
    await crash();
    await app.waitExit();
    assert.equal(history(id), before);

    await reopen(3);
    assert.deepEqual(state(), saved);
    assert.ok(all(id).includes("\nfechado"));
    assert.equal(separators(id), 2);
  });

  step("fechar apaga o que foi salvo, e um exit com o programa fechado também", async () => {
    const files = () =>
      ["status", "history", "folder", "restore", "ended"].flatMap((sub) =>
        readdirSync(path.join(app.dir, DATA, sub)).filter((file) => !file.endsWith(".tmp")),
      );
    const id = await app.typeAndFind("aqui");
    await keyboard.press("Control+Shift+W");
    await until("terminal fechado", () => app.sessions().length === 2);
    await until("arquivos apagados", () => !files().includes(id));

    const rest = app.sessions();
    await closeWindow();
    for (const session of rest) {
      app.tmux("send-keys", "-t", `=${session}:`, "C-u", "exit", "Enter");
    }
    await until("servidor encerrado", () => app.sessions().length === 0);
    await app.open();
    await until("terminal novo", () => state().terminals.length === 1);
    assert.equal(state().terminals[0].name, "Terminal 1");
    assert.deepEqual(state().lost, []);
    assert.ok(!files().some((file) => [id, ...rest].includes(file)));
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
