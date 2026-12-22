import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { ROW_HEIGHT, WINDOW_CLOSE, row, rowY, start, until } from "./app.mjs";
import { startKwin } from "./kwin.mjs";

const TERMINAL = [600, 400];
const LOG = "notificacoes.jsonl";
const clip = (index) => ({ x: 14, y: rowY(index) - ROW_HEIGHT / 2, width: 175, height: ROW_HEIGHT });

/** O barramento do teste inicia o serviço falso na primeira notificação, no lugar do serviço do sistema. */
function fakeNotifications(dir) {
  const services = path.join(dir, "data/dbus-1/services");
  mkdirSync(services, { recursive: true });
  const script = path.join(import.meta.dirname, "notificacoes.py");
  const name = "org.freedesktop.Notifications";
  const service = `[D-BUS Service]\nName=${name}\nExec=/usr/bin/python3 "${script}" "${path.join(dir, LOG)}"\n`;
  writeFileSync(path.join(services, `${name}.service`), service);
}

/** Ações comuns às duas telas. */
function helpers(app) {
  const log = () => app.read(LOG).split("\n").filter(Boolean).map((line) => JSON.parse(line));
  const fields = (id) => app.read(`data/surubash/status/${id}`).trimEnd().split("\x1f");
  return {
    notifications: () => log().filter((entry) => entry.title),
    isWithdrawn: (id) => log().some((entry) => entry.closed === id),
    fields,
    isSeen: (id) => existsSync(path.join(app.dir, "data/surubash/seen", id)),
    ready: (id) => until("prompt", () => fields(id).length >= 7),
    async run(id, command) {
      app.tmux("send-keys", "-t", `=${id}:`, "-l", command);
      app.tmux("send-keys", "-t", `=${id}:`, "Enter");
      // Um comando rápido pode já ter terminado.
      await until(`início de ${command}`, () => [fields(id)[2], fields(id)[6]].includes(command));
    },
    finished: (id, command) =>
      until(`fim de ${command}`, () => fields(id)[1] === "" && fields(id)[6] === command, 20_000),
    click(id, token) {
      const target = ["--dest", "org.freedesktop.Notifications", "--object-path", "/org/freedesktop/Notifications"];
      const method = ["--method", "org.freedesktop.Notifications.Click", String(id), token];
      execFileSync("gdbus", ["call", "--address", app.bus(), ...target, ...method], { env: app.env });
    },
  };
}

describe("avisos de tarefa longa", () => {
  let app, keyboard, mouse, ui;
  let first, second, short, grouped;
  const image = async (index) => (await app.page.screenshot({ clip: clip(index) })).toString("base64");
  const surfaces = (expected) =>
    until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
  const press = async (...keys) => {
    for (const key of keys) await keyboard.press(key);
  };
  const newTerminal = async () => {
    const before = app.sessions();
    await press("Control+Shift+T");
    await until("terminal novo", () => app.sessions().length === before.length + 1);
    const id = app.sessions().find((item) => !before.includes(item));
    await ui.ready(id);
    return id;
  };
  const submitName = async (name) => {
    await surfaces(2);
    await keyboard.type(name);
    await press("Enter");
    await surfaces(1);
  };
  const close = async () => {
    await mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
  };

  let broken = false;
  const step = (title, run) =>
    test(title, async (context) => {
      if (broken) return context.skip("uma etapa anterior falhou");
      try {
        await run();
      } catch (error) {
        broken = true;
        await app.screenshot("avisos-falha");
        throw error;
      }
    });

  before(async () => {
    app = await start({ prepare: fakeNotifications });
    ({ keyboard, mouse } = app.page);
    ui = helpers(app);
    [first] = app.sessions();
    await ui.ready(first);
    await mouse.click(...TERMINAL);
    second = await newTerminal();
    await press("Control+Shift+R");
    await submitName("web <b>&");
    short = await newTerminal();
    await press("Control+Shift+G");
    await submitName("api");
    await press("Control+Shift+L", "ArrowDown");
    grouped = await newTerminal();
    await press("Control+Shift+L", "ArrowLeft", "ArrowLeft", "Escape");
    // Do grupo recolhido, Ctrl+Tab vai para o primeiro terminal.
    await press("Control+Tab");
    assert.equal(await app.typeAndFind("primeiro"), first);
    await press("Control+U");
  });
  after(() => app?.stop());

  let idle, idleGroup;
  step("avisa só o que durou 10 segundos e está fora de foco", async () => {
    idle = await image(1);
    idleGroup = await image(3);
    await Promise.all([
      ui.run(first, "sleep 10.1; true"),
      ui.run(second, "sleep 10.2"),
      ui.run(short, "sleep 9"),
      ui.run(grouped, "sleep 10.3; (exit 3)"),
    ]);
    await ui.finished(first, "sleep 10.1; true");
    await ui.finished(second, "sleep 10.2");
    await ui.finished(short, "sleep 9");
    await ui.finished(grouped, "sleep 10.3; (exit 3)");
    await until("notificações", () => ui.notifications().length >= 2);
    const texts = ui.notifications().map(({ app, title, body, actions }) => [app, title, body, actions[0]]);
    assert.deepEqual(texts.sort(), [
      ["Surubash", "Terminal 3: sleep 10.3; (exit 3)", "Erro 3 após 0:10", "default"],
      ["Surubash", "web <b>&: sleep 10.2", "Concluído em 0:10", "default"],
    ]);
    await until("visto em foco", () => ui.isSeen(first));
    assert.ok(!ui.isSeen(second) && !ui.isSeen(grouped));
    await until("destaque na linha", async () => (await image(1)) !== idle);
    await until("destaque no grupo", async () => (await image(3)) !== idleGroup);
    await app.screenshot("avisos-destaques");
  });

  step("um comando curto não tira o destaque nem repete o aviso", async () => {
    const highlighted = await image(1);
    await ui.run(second, "true");
    await ui.finished(second, "true");
    await ui.run(second, "sleep 1");
    await ui.finished(second, "sleep 1");
    assert.equal(await image(1), highlighted);
    assert.equal(ui.notifications().length, 2);
  });

  step("clicar abre o terminal do grupo recolhido e tira o destaque", async () => {
    const { id } = ui.notifications().find(({ body }) => body.startsWith("Erro"));
    ui.click(id, "autorizacao");
    await until("visto", () => ui.isSeen(grouped));
    await until("notificação retirada", () => ui.isWithdrawn(id));
    assert.equal(await app.typeAndFind("aberto"), grouped);
    await press("Control+U");
    await app.screenshot("avisos-grupo-aberto");
  });

  step("abrir o terminal tira o destaque e a notificação", async () => {
    const { id } = ui.notifications().find(({ body }) => body.startsWith("Concluído"));
    await mouse.click(...row(1));
    await until("visto", () => ui.isSeen(second));
    await until("notificação retirada", () => ui.isWithdrawn(id));
    await press("Control+Tab");
    await mouse.move(...TERMINAL);
    await until("linha sem destaque", async () => (await image(1)) === idle);
  });

  step("avisa com o painel na frente, e clicar o fecha", async () => {
    await press("Control+Shift+K");
    await surfaces(2);
    await ui.run(short, "sleep 10.4");
    await ui.run(second, "sleep 10.5; false");
    await ui.run(grouped, "sleep 10.5");
    await ui.finished(second, "sleep 10.5; false");
    await until("notificações", () => ui.notifications().length === 5);
    const find = (text) => ui.notifications().find(({ title }) => title.endsWith(text));
    const selected = find("Terminal 2: sleep 10.4");
    const closed = find("sleep 10.5; false");
    ui.click(selected.id, "autorizacao");
    await surfaces(1);
    assert.equal(await app.typeAndFind("painel"), short);
    await press("Control+U");

    // Clicar no aviso de um terminal que já terminou não faz nada.
    app.tmux("send-keys", "-t", `=${second}:`, "exit", "Enter");
    await until("terminal terminado", () => !app.sessions().includes(second));
    await until("notificação retirada", () => ui.isWithdrawn(closed.id));
    ui.click(closed.id, "autorizacao");
    assert.equal(await app.typeAndFind("continua"), short);
    await press("Control+U");
  });

  step("o que termina com o programa fechado aparece ao reabrir, até ser visto", async () => {
    await mouse.move(...TERMINAL);
    await press("Control+Tab");
    await until("primeiro terminal", async () => (await app.typeAndFind("volta")) === first);
    await press("Control+U");
    const idleRows = [await image(0), await image(1)];
    await ui.run(first, "sleep 10.6; false");
    await ui.run(short, "sleep 10.7");
    // Fechado o programa, o clique não teria quem o atendesse.
    const pending = ui.notifications().find(({ title }) => title.endsWith(": sleep 10.5"));
    assert.ok(!ui.isWithdrawn(pending.id));
    await close();
    await until("notificação retirada", () => ui.isWithdrawn(pending.id));
    await ui.finished(first, "sleep 10.6; false");
    await ui.finished(short, "sleep 10.7");
    await ui.run(first, "true");
    await ui.finished(first, "true");
    await app.open();
    await mouse.move(...TERMINAL);
    await until("destaque no terminal aberto", async () => (await image(0)) !== idleRows[0]);
    await until("destaque no outro", async () => (await image(1)) !== idleRows[1]);
    await app.screenshot("avisos-reaberto");
    assert.equal(ui.notifications().length, 5);

    // A primeira tecla mostra que há alguém ali.
    await press("Shift");
    await until("sem destaque", async () => (await image(0)) === idleRows[0]);
    assert.notEqual(await image(1), idleRows[1]);
    await close();
    await app.open();
    await mouse.move(...TERMINAL);
    await until("o não visto continua", async () => (await image(1)) !== idleRows[1]);
    await until("o visto não volta", async () => (await image(0)) === idleRows[0]);
    assert.equal(ui.notifications().length, 5);
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});

test("no Wayland, clicar pede ao compositor para trazer a janela", async () => {
  const app = await start({ prepare: fakeNotifications });
  try {
    const ui = helpers(app);
    const [first] = app.sessions();
    await ui.ready(first);
    await app.page.keyboard.press("Control+Shift+T");
    await until("segundo terminal", () => app.sessions().length === 2);
    const second = app.sessions()[1];
    await ui.ready(second);
    await app.page.mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
    const kwin = await startKwin(app);
    Object.assign(app.env, kwin.env, { WAYLAND_DEBUG: "client" });
    await app.open();
    await until("terminais", () => app.tmux("list-clients").split("\n").length === 2);
    await ui.run(first, "sleep 10.1; false");
    await ui.run(second, "sleep 10.2");
    await until("notificação", () => ui.notifications().some(({ title }) => title.includes("10.2")), 20_000);
    const { id } = ui.notifications().find(({ title }) => title.includes("10.2"));
    ui.click(id, "autorizacao-do-clique");
    await until("visto", () => ui.isSeen(second));
    await until("pedido ao compositor", () => /xdg_activation_v1.*activate\("autorizacao-do-clique"/.test(app.read("log")));
  } finally {
    await app.stop();
  }
});
