import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, renameSync, symlinkSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { BINARY, WINDOW_CLOSE, start, until } from "./app.mjs";

describe("programa instalado", () => {
  let app, systemPath;
  const STATE = "data/surubash/state.json";

  const closeWindow = async () => {
    await app.page.mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
  };

  before(async () => {
    app = await start();
    systemPath = app.env.PATH;
  });
  after(() => app?.stop());

  test("sem o tmux, explica a falta e abre os terminais depois de instalado", async () => {
    const [terminal] = app.sessions();
    await closeWindow();
    const state = app.read(STATE);
    assert.ok(state.includes(terminal));

    const bin = path.join(app.dir, "bin");
    const add = (name) => symlinkSync(path.join("/usr/bin", name), path.join(bin, name));
    mkdirSync(bin);
    ["dbus-run-session", "dbus-daemon", "systemd-run", "systemctl", "env", "sh", "cat"].forEach(add);
    app.env.PATH = bin;
    await app.launch();
    await until("mensagem", app.surfaces);
    await app.page.waitForTimeout(500);
    await app.screenshot("sem-tmux");
    assert.equal(app.tmux("list-clients"), "");
    assert.equal(app.read(STATE), state, "a organização salva não muda");

    await app.page.keyboard.press("Enter");
    await until("mensagem de novo", app.surfaces);
    add("tmux");
    await app.page.waitForTimeout(500);
    await app.page.keyboard.press("Enter");
    await until("terminal conectado", () => app.tmux("list-clients"));
    assert.deepEqual(app.sessions(), [terminal]);
    app.env.PATH = systemPath;
    await until("janela principal", app.surfaces);
    await app.page.waitForTimeout(500);
    await app.screenshot("com-tmux");
    await closeWindow();
  });

  test("um terminal criado depois de atualizar o programa aberto usa o executável novo", async () => {
    const installed = path.join(app.dir, "surubash");
    copyFileSync(BINARY, installed);
    await app.open(installed);
    // Como o pacman: o arquivo novo toma o lugar do que está em uso.
    copyFileSync(BINARY, `${installed}.new`);
    renameSync(`${installed}.new`, installed);
    const before = app.sessions();
    await app.page.keyboard.press("Control+Shift+T");
    await until("terminal novo", () => app.sessions().length > before.length);
    const id = app.sessions().find((item) => !before.includes(item));
    await until("prompt", () => app.screen(id));
    app.tmux("send-keys", "-t", `=${id}:`, "clear; [[ -x $_surubash_bin ]] && echo usa:$_surubash_bin", "Enter");
    await until("executável novo", () => app.screen(id).replaceAll("\n", "").includes(`usa:${installed}`));
    assert.ok(!app.screen(id).includes("(deleted)"));
  });

  test("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
