import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, realpathSync, rmSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { startApi } from "./api.mjs";
import { WINDOW_CLOSE, start, until } from "./app.mjs";
import { CLAUDE, agents, prepareClaude } from "./claude.mjs";

for (const shell of ["/bin/zsh", "/bin/bash"]) {
  describe(`conversa retomada após desligar (${shell})`, { skip: !CLAUDE && "sem o Claude instalado" }, () => {
    let api, app, ui;
    before(async () => {
      api = await startApi();
      app = await start({ shell, prepare: prepareClaude(api) });
      ui = agents(app);
    });
    after(async () => {
      await app?.stop();
      api?.stop();
    });

    test("volta ao abrir o terminal, e só a que estava aberta", async () => {
      const { keyboard, mouse } = app.page;
      const newTerminal = async () => {
        const old = app.sessions();
        await keyboard.press("Control+Shift+T");
        await until("terminal novo", () => app.sessions().length === old.length + 1);
        return app.sessions().find((id) => !old.includes(id));
      };
      const [first] = app.sessions();
      const ids = [first, await newTerminal(), await newTerminal(), await newTerminal()];
      const [, second, ended, lost] = ids;
      for (const id of ids) {
        await ui.open(id);
        await ui.say(id, `diga marca-${ids.indexOf(id)}`);
        await until("resposta", () => ui.isIdle(id) && app.screen(id).includes("resposta pronta"));
      }
      const sessions = ids.map((id) => ui.record(id).session);
      await ui.leave(ended);
      // Um agente no meio do turno também volta.
      await ui.say(second, "espere 60 s");
      await mouse.click(...WINDOW_CLOSE);
      await app.waitExit();
      const scopes = app.sessions().map((id) => `surubash-${id}*.scope`);
      execFileSync("systemctl", ["--user", "stop", ...scopes]);
      await until("servidor encerrado", () => app.sessions().length === 0);
      const projects = path.join(app.dir, "claude/projects");
      for (const project of readdirSync(projects)) {
        rmSync(path.join(projects, project, `${sessions[3]}.jsonl`), { force: true });
      }

      await app.open();
      await until("terminais", () => app.sessions().length === 4);
      const pending = () => readdirSync(path.join(app.dir, "data/surubash/resume")).sort();
      const isBack = (index) => () =>
        ui.record(ids[index]).session === sessions[index] && ui.isIdle(ids[index]) && app.screen(ids[index]).includes(`marca-${index}`);
      await until("primeira conversa", isBack(0), 20_000);
      const folder = app.tmux("display", "-p", "-t", `=${first}:`, "#{pane_current_path}");
      assert.equal(folder, realpathSync(path.join(app.dir, "projeto")));
      await until("os outros no prompt", () => [second, ended, lost].every((id) => ui.shell(id)[0]));
      await sleep(1000);
      assert.deepEqual(pending(), [second, lost].sort(), "espera a pessoa abrir");
      assert.ok(!ui.record(second).session);

      await keyboard.press("Control+Tab");
      await until("segunda conversa", isBack(1), 20_000);
      await app.screenshot(`claude-retomado-${path.basename(shell)}`);
      // Os hooks também acompanham a conversa retomada.
      await ui.say(second, "diga oi");
      await until("parado", () => ui.isIdle(second));

      await keyboard.press("Control+Tab");
      await sleep(1000);
      assert.ok(!app.screen(ended).includes("claude --resume"));
      await keyboard.press("Control+Tab");
      await until("motivo", () => app.screen(lost).includes("No conversation found"), 20_000);
      await app.screenshot(`claude-sem-conversa-${path.basename(shell)}`);
      await until("shell livre", () => !ui.shell(lost)[1]);
      assert.equal(await app.typeAndFind("normal"), lost);
      assert.deepEqual(pending(), []);
      assert.deepEqual(app.warnings(), []);
    });
  });
}
