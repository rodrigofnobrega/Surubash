import assert from "node:assert/strict";
import { existsSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { start, until } from "./app.mjs";
import { startKwin } from "./kwin.mjs";

const WINDOW_CLOSE = [994, 31];
const TERMINAL = [600, 400];
const ROW_HEIGHT = 38;
const row = (index) => [100, 120 + ROW_HEIGHT * index];

describe("grupos de terminais", () => {
  let app, keyboard, mouse;
  const surfaces = (expected) =>
    until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
  const state = () => JSON.parse(app.read("data/surubash/state.json"));
  const nameOf = (id) => state().terminals.find((item) => item.id === id)?.name ?? "perdido";
  const idOf = (name) => state().terminals.find((item) => item.name === name).id;
  /** Barra lateral em uma linha: `A api[B C] web-[]`, em que `-` é um grupo recolhido. */
  const sidebar = () => {
    const { layout, terminals } = state();
    if (!layout) return terminals.map(({ name }) => name).join(" ");
    const item = ({ terminal, group }) =>
      group
        ? `${group.name}${group.collapsed ? "-" : ""}[${group.terminals.map(nameOf).join(" ")}]`
        : nameOf(terminal);
    return layout.map(item).join(" ");
  };
  const becomes = async (expected) => {
    try {
      await until("barra lateral", () => sidebar() === expected);
    } catch {
      assert.equal(sidebar(), expected);
    }
  };
  const press = async (...keys) => {
    for (const key of keys) await keyboard.press(key);
  };
  const submitName = async (name) => {
    await surfaces(2);
    await keyboard.type(name);
    await press("Enter");
    await surfaces(1);
  };
  const newGroup = async (name) => {
    await press("Control+Shift+G");
    await submitName(name);
  };
  const newTerminal = async (name) => {
    const before = app.sessions().length;
    await press("Control+Shift+T");
    await until("terminal novo", () => app.sessions().length === before + 1);
    await press("Control+Shift+R");
    await submitName(name);
  };
  /** Abre o menu da linha e escolhe um item pela posição dele. */
  const menu = async (index, ...positions) => {
    await mouse.click(...row(index), { button: "right" });
    await surfaces(2);
    for (const position of positions) {
      for (let step = 0; step < position; step++) await press("ArrowDown");
      await press("Enter");
    }
  };
  const pane = (id, format) => app.tmux("display", "-p", "-t", `=${id}:`, format);
  /** Muda se o processo, o cliente do tmux ou a conexão dele for outro. */
  const identity = (id) => {
    const client = "#{client_pid} #{client_tty} #{client_created}";
    const clients = app.tmux("list-clients", "-t", `=${id}`, "-F", client);
    assert.match(clients, /^\d+ \S+ \d+$/);
    return `${pane(id, "#{pane_pid} #{session_created}")} ${clients}`;
  };
  const lines = (file) => app.read(file).split("\n").length;
  const advances = async (file) => {
    const before = lines(file);
    await until(`${file} avançando`, () => lines(file) > before + 5);
  };
  const send = (id, ...keys) => app.tmux("send-keys", "-t", `=${id}:`, ...keys);
  const isRunning = (id) => app.read(`data/surubash/status/${id}`).split("\x1f")[1] !== "";
  const run = async (id, command) => {
    // Apaga o que uma etapa anterior deixou digitado.
    send(id, "C-u", command, "Enter");
    await until("comando iniciado", () => isRunning(id));
  };
  const interrupt = async (id) => {
    send(id, "C-c");
    await until("comando interrompido", () => !isRunning(id));
  };
  const closeWindow = async () => {
    await mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
    await until("clientes desconectados", () => !app.tmux("list-clients"));
  };
  const reopen = async () => {
    const expected = app.sessions().length || 1;
    await app.open();
    const clients = () => app.tmux("list-clients").split("\n").length;
    await until("terminais reconectados", () => clients() === expected);
  };

  // Cada etapa parte do ponto em que a anterior parou.
  let broken = false;
  const step = (title, run) =>
    test(title, async (context) => {
      if (broken) return context.skip("uma etapa anterior falhou");
      try {
        await run();
      } catch (error) {
        broken = true;
        await app.screenshot("grupos-falha");
        throw error;
      }
    });

  before(async () => {
    app = await start();
    ({ keyboard, mouse } = app.page);
    await until("terminal salvo", () => sidebar() === "Terminal 1");
    await until("prompt", () => app.screen(app.sessions()[0]));
  });
  after(() => app?.stop());

  step("cria, renomeia, recolhe e expande pelo teclado", async () => {
    await press("Control+Shift+R");
    await submitName("A");
    for (const [name, key] of [["descartado", "Escape"], ["  ", "Enter"]]) {
      await press("Control+Shift+G");
      await surfaces(2);
      await keyboard.type(name);
      await press(key);
      await surfaces(1);
    }
    assert.equal(state().layout, undefined);
    await newGroup("api");
    await newGroup("web_app");
    await becomes("A api[] web_app[]");

    await press("Control+Shift+L", "ArrowDown", "ArrowDown", "Control+Shift+R");
    await submitName("web");
    await becomes("A api[] web[]");

    await press("Control+Shift+L", "ArrowDown", "ArrowLeft");
    await becomes("A api-[] web[]");
    await press("ArrowRight");
    await becomes("A api[] web[]");
    await press("Enter");
    await becomes("A api-[] web[]");
    await press("Escape");
    assert.equal(await app.typeAndFind("noterminal"), idOf("A"));
  });

  step("os atalhos novos não tiram teclas do shell", async () => {
    const id = idOf("A");
    await run(id, "clear; stty raw -echo; echo pronto; head -c 19 | cat -v; stty sane");
    await until("leitura das teclas", () => app.screen(id).startsWith("pronto"));
    await press("Control+G", "Control+L", "Control+PageUp", "ArrowLeft", "Escape", "Shift+F10");
    await until("teclas entregues", () => app.screen(id).includes("^G^L^[[5;5~^[[D^[^[[21;2~"));
  });

  step("abre um terminal direto no grupo, pelo teclado e pelo menu", async () => {
    await press("Control+Shift+L", "ArrowDown");
    await newTerminal("B");
    // O grupo estava recolhido: abrir um terminal nele o expande.
    await becomes("A api[B] web[]");
    await menu(3, 0);
    await until("terminal em web", () => app.sessions().length === 3);
    await press("Control+Shift+R");
    await submitName("C");
    await becomes("A api[B] web[C]");
    assert.equal(await app.typeAndFind("emweb"), idOf("C"));
    await mouse.move(...TERMINAL);
    await app.screenshot("grupos-expandidos");
  });

  step("move pelo menu e pelo teclado, sem interromper nem reconectar", async () => {
    const id = idOf("A");
    await run(id, `while sleep 0.05; do date +%N >> ${app.dir}/contador; done`);
    const original = identity(id);
    const moved = async (expected) => {
      await becomes(expected);
      assert.equal(identity(id), original);
      await advances("contador");
    };

    // Em "Mover para", o primeiro item volta ao menu anterior.
    await menu(0, 1, 2);
    await surfaces(1);
    await moved("api[B] web[C A]");
    await menu(4, 1, 1);
    await surfaces(1);
    await moved("api[B A] web[C]");
    await menu(2, 1, 2);
    await surfaces(1);
    await moved("api[B] A web[C]");

    const path = ["api[B] web[A C]", "api[B] web[C A]", "api[B] web[C] A"];
    for (const expected of path) {
      await press("Control+Shift+PageDown");
      await moved(expected);
    }
    await press("Control+Shift+PageDown");
    for (const expected of [...path.reverse().slice(1), "api[B] A web[C]", "api[B A] web[C]"]) {
      await press("Control+Shift+PageUp");
      await moved(expected);
    }

    // O grupo inteiro também anda.
    await press("Control+Shift+L", "ArrowLeft", "Control+Shift+PageDown");
    await moved("web[C] api[B A]");
    await press("Control+Shift+PageUp", "Escape");
    await moved("api[B A] web[C]");
    await interrupt(id);
    assert.equal(await app.typeAndFind("aindaaqui"), id);
  });

  step("Ctrl+Tab pula grupos recolhidos, e recolher não troca de terminal", async () => {
    await newTerminal("D");
    await becomes("api[B A] web[C] D");
    await press("Control+Tab");
    assert.equal(await app.typeAndFind("primeirob"), idOf("B"));

    await mouse.click(...row(0));
    await becomes("api-[B A] web[C] D");
    assert.equal(await app.typeAndFind("recolhidob"), idOf("B"));
    await mouse.move(...TERMINAL);
    await app.screenshot("grupos-recolhido");

    await press("Control+Tab");
    assert.equal(await app.typeAndFind("puloua"), idOf("C"));
    await press("Control+Tab", "Control+Tab");
    assert.equal(await app.typeAndFind("puloude"), idOf("C"));
    await press("Control+Shift+Tab");
    assert.equal(await app.typeAndFind("voltad"), idOf("D"));
  });

  step("reabre com os mesmos grupos, nomes e ordem", async () => {
    const saved = state();
    await closeWindow();
    await reopen();
    assert.deepEqual(state(), saved);
    // O primeiro terminal visível é o que abre.
    assert.equal(await app.typeAndFind("reaberto"), idOf("C"));
    await app.screenshot("grupos-reaberto");
  });

  step("move arrastando, sem interromper nem reconectar", async () => {
    await press("Control+Shift+L", "ArrowUp", "ArrowUp", "ArrowRight", "Escape");
    await becomes("api[B A] web[C] D");
    await closeWindow();
    const broadway = { ...app.env };
    const kwin = await startKwin(app);
    Object.assign(app.env, kwin.env);
    await reopen();
    const ids = app.sessions();
    const original = ids.map(identity);
    // A janela ocupa a tela inteira do KWin. `part` vai de 0, no alto da linha, a 1.
    const at = (index, part = 0.5) => [86, 90 + ROW_HEIGHT * index + 36 * part];
    // Enquanto a janela não aparece, o arrasto não tem efeito e é repetido.
    await until("janela no KWin", async () => {
      await kwin.drag(at(5), at(1, 0.2));
      const moved = until("arrasto", () => sidebar() === "api[D B A] web[C]", 1000);
      return moved.catch(() => false);
    });

    for (const [from, to, expected] of [
      [at(1), at(3, 0.8), "api[B A D] web[C]"],
      [at(1), at(4), "api[A D] web[C B]"],
      [at(2), at(0, 0.1), "D api[A] web[C B]"],
      [at(4), at(9), "D api[A] web[B] C"],
      [at(1), at(4, 0.8), "D web[B] api[A] C"],
      [at(1), at(1, 0.9), "D web[B] api[A] C"],
      [at(5), at(1), "D web[B C] api[A]"],
      [at(0), at(1, 0.2), "D web[B C] api[A]"],
      [at(4), at(0, 0.2), "api[A] D web[B C]"],
    ]) {
      await kwin.drag(from, to);
      await becomes(expected);
    }
    assert.deepEqual(ids.map(identity), original);

    process.kill(app.pid(), "SIGTERM");
    await app.waitExit();
    Object.assign(app.env, broadway);
    await until("clientes desconectados", () => !app.tmux("list-clients"));
    await reopen();
    await becomes("api[A] D web[B C]");
  });

  step("apagar um grupo confirma, e pergunta de novo se algo mudou", async () => {
    await newTerminal("E");
    await press("Control+Shift+PageUp");
    await becomes("api[A] D web[B C E]");
    const [a, b, c, d, e] = ["A", "B", "C", "D", "E"].map(idOf);
    const others = [a, d].map(identity);
    const pids = [b, c, e].map((id) => pane(id, "#{pane_pid}"));
    await run(b, "sleep 1000");
    await run(d, "sleep 1000");
    await press("Control+Shift+L", "ArrowLeft", "Control+Shift+W");
    await surfaces(2);
    await app.screenshot("grupos-apagar");
    await press("Escape");
    await surfaces(1);
    assert.equal(app.sessions().length, 5);

    // Com o diálogo aberto, um terminal começa a processar e outro termina.
    await press("Control+Shift+L", "ArrowLeft", "Control+Shift+W");
    await surfaces(2);
    await run(c, "sleep 1000");
    send(e, "C-u", "exit", "Enter");
    await becomes("api[A] D web[B C]");
    const windows = app.page.locator("body > div:visible");
    await windows.evaluateAll((items) => items.forEach((item) => (item.dataset.old = "")));
    await press("Tab", "Enter");
    const fresh = app.page.locator("body > div:not([data-old]):visible");
    await until("segunda pergunta", async () => (await fresh.count()) === 1);
    await app.screenshot("grupos-apagar-de-novo");
    assert.equal(app.sessions().length, 4);
    await press("Tab", "Enter");
    await becomes("api[A] D");
    await until("processos encerrados", () => !pids.some((pid) => existsSync(`/proc/${pid}`)));
    assert.deepEqual(app.sessions().sort(), [a, d].sort());
    assert.deepEqual([a, d].map(identity), others);
    assert.deepEqual(state().lost, []);
    await surfaces(1);
  });

  step("grupo vazio continua existindo e é apagado sem pergunta", async () => {
    await newGroup("vazio");
    send(idOf("A"), "C-u", "exit", "Enter");
    await becomes("api[] D vazio[]");
    await closeWindow();
    await reopen();
    await becomes("api[] D vazio[]");
    await menu(2, 3);
    await becomes("api[] D");
    await surfaces(1);
  });

  step("um terminal perdido com o servidor guarda o grupo e a posição", async () => {
    await press("Control+Shift+L", "ArrowUp");
    await newTerminal("F");
    await newTerminal("G");
    await becomes("api[F] D G");
    const { layout, terminals } = state();
    app.tmux("kill-server");
    await until("terminais fora da lista", () => state().terminals.length === 0);
    assert.deepEqual(state(), { terminals: [], lost: terminals, layout });
    // Várias linhas somem de uma vez, e o broadway.js às vezes falha e para de desenhar.
    await app.page.reload();
    await surfaces(1);

    await closeWindow();
    await reopen();
    await until("terminal novo", () => state().terminals.length === 1);
    assert.equal(sidebar(), "api[perdido] perdido perdido Terminal 1");
    assert.deepEqual(state().lost, terminals);
    assert.deepEqual(state().layout.slice(0, 3), layout);
    await app.screenshot("grupos-servidor-perdido");
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
