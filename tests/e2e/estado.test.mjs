import assert from "node:assert/strict";
import { existsSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { start, until } from "./app.mjs";

const WINDOW_CLOSE = [994, 31];
const OUTSIDE = [600, 400];
const STATUS = "data/surubash/status";
// Pedaços da linha de um terminal: o ícone do estado e o cronômetro.
const icon = (index) => ({ x: 24, y: 109 + 38 * index, width: 22, height: 22 });
const time = (index) => ({ x: 145, y: 109 + 38 * index, width: 40, height: 22 });
const SIDEBAR = { x: 14, y: 100, width: 175, height: 550 };

const uptime = () => Number(readFileSync("/proc/uptime", "utf8").split(" ")[0]);

for (const shell of ["/bin/zsh", "/bin/bash", "/bin/sh"]) {
  describe(`estado com ${shell}`, () => {
    let app, keyboard, mouse;
    const name = (text) => `estado-${path.basename(shell)}-${text}`;
    const image = async (clip) => (await app.page.screenshot({ clip })).toString("base64");
    const surfaces = (expected) =>
      until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
    const clients = () => app.tmux("list-clients").split("\n").filter(Boolean).length;
    /** Campos gravados pelo shell. */
    const status = (id) => {
      const [, start, command, , , code, last] = app.read(`${STATUS}/${id}`).split("\x1f");
      return { start: Number(start), command, code, last: last?.trim() };
    };
    const started = (id) => until("início gravado", () => status(id).start);
    const finished = (id) => until("fim gravado", () => status(id).start === 0);
    /** Espera a imagem de `clip` satisfazer `check` e devolve quanto demorou, em segundos. */
    const delay = async (clip, since, check) => {
      await until("mudança na barra lateral", async () => check(await image(clip)));
      return uptime() - since;
    };
    /** Um laço só com comandos internos, que termina quando o arquivo aparece. */
    const flag = () => path.join(app.dir, "fim");
    const loop = () => keyboard.type(`until [ -e ${flag()} ]; do :; done\n`);
    const endLoop = async (id) => {
      writeFileSync(flag(), "");
      if (id) await finished(id);
    };

    let broken = false;
    const step = (title, run) =>
      test(title, async (context) => {
        if (broken) return context.skip("uma etapa anterior falhou");
        try {
          await run();
        } catch (error) {
          broken = true;
          await app.screenshot(name("falha"));
          throw error;
        }
      });

    before(async () => {
      app = await start({ shell });
      ({ keyboard, mouse } = app.page);
      await mouse.move(...OUTSIDE);
      await until("prompt", () => app.screen(app.sessions()[0]));
    });
    after(() => app?.stop());

    if (shell === "/bin/sh") {
      step("sem integração, o terminal funciona e o indicador não aparece", async () => {
        const [id] = app.sessions();
        const before = await image(SIDEBAR);
        await keyboard.type("echo $((40 + 2)); sleep 30\n");
        await until("comando em execução", () => /^42$/m.test(app.screen(id)));
        // Mais que o segundo em que o indicador teria de aparecer.
        const limit = Date.now() + 1500;
        while (Date.now() < limit) assert.equal(await image(SIDEBAR), before);
        await app.screenshot(name("sem-indicador"));
        assert.ok(!existsSync(path.join(app.dir, STATUS, id)));

        // A confirmação continua funcionando pelo /proc.
        await keyboard.press("Control+Shift+W");
        await surfaces(2);
        await keyboard.press("Escape");
        await surfaces(1);
      });
    } else {
      let idleIcon, busyIcon, idleTime;
      /** Imagem do cronômetro para cada número de segundos. */
      const clocks = new Map();

      step("mostra o início e o fim em até 1 segundo", async () => {
        const [id] = app.sessions();
        await until("estado inicial", () => app.read(`${STATUS}/${id}`));
        idleTime = await image(time(0));
        await until("ícone de parado", async () => (await image(icon(0))) !== (await image(time(0))));
        idleIcon = await image(icon(0));

        const delays = [];
        for (let round = 0; round < 5; round++) {
          rmSync(flag(), { force: true });
          await loop();
          const start = await started(id);
          delays.push(await delay(time(0), start, (now) => now !== idleTime));
          await until("ícone de processando", async () => (busyIcon = await image(icon(0))) !== idleIcon);
          writeFileSync(flag(), "");
          delays.push(await delay(time(0), uptime(), (now) => now === idleTime));
          await until("ícone de parado", async () => (await image(icon(0))) === idleIcon);
        }
        console.log(`atrasos com ${shell}: ${delays.map((value) => value.toFixed(2)).join(" ")} s`);
        assert.ok(Math.max(...delays) < 1, `atrasos: ${delays}`);
        assert.equal(statSync(path.join(app.dir, STATUS, id)).mode & 0o777, 0o600);
      });

      step("atualiza o cronômetro a cada segundo", async () => {
        const [id] = app.sessions();
        await keyboard.type("sleep 14; (exit 3)\n");
        const start = await started(id);
        // Cada imagem nova é o segundo seguinte e aparece perto da virada dele.
        let last = idleTime;
        while (clocks.size < 13) {
          const now = await image(time(0));
          if (now === last) {
            assert.ok(uptime() - start < clocks.size + 1, `parado em ${clocks.size - 1} s`);
            continue;
          }
          last = now;
          const late = uptime() - start - clocks.size;
          assert.ok(late > -0.05 && late < 1, `${clocks.size} s, com diferença de ${late}`);
          clocks.set(clocks.size, now);
        }
        await app.screenshot(name("processando"));
        assert.equal(new Set(clocks.values()).size, 13);

        await finished(id);
        assert.equal(status(id).code, "3");
        assert.equal(status(id).last, "sleep 14; (exit 3)");
        await until("sem cronômetro", async () => (await image(time(0))) === idleTime);
        await mouse.move(90, 120);
        await mouse.move(100, 121);
        await surfaces(2);
        await app.screenshot(name("dica"));
        await mouse.move(...OUTSIDE);
        await surfaces(1);
      });

      step("mantém o tempo depois de fechar e reabrir o programa", async () => {
        const [id] = app.sessions();
        rmSync(flag(), { force: true });
        await loop();
        const start = await started(id);
        await mouse.click(...WINDOW_CLOSE);
        await app.waitExit();
        await until("5 segundos com o programa fechado", () => uptime() - start > 5);
        await app.open();
        await mouse.move(...OUTSIDE);
        // O número certo para este instante, conforme as imagens da etapa anterior.
        let before;
        const shown = await until("cronômetro reaberto", async () => {
          before = uptime() - start;
          const now = await image(time(0));
          return [...clocks].find(([, clock]) => clock === now);
        });
        const range = [before - 2, uptime() - start];
        assert.ok(range[0] < shown[0] && shown[0] <= range[1], `${shown[0]} s, fora de ${range}`);
        assert.ok(shown[0] >= 5);
        await app.screenshot(name("reaberto"));
        await until("cronômetro avançando", async () => (await image(time(0))) !== shown[1]);

        // O fim com o programa fechado também aparece ao reabrir.
        await mouse.click(...WINDOW_CLOSE);
        await app.waitExit();
        await endLoop(id);
        await app.open();
        await mouse.move(...OUTSIDE);
        await until("terminal parado", async () => (await image(icon(0))) === idleIcon);
        await until("sem cronômetro", async () => (await image(time(0))) === idleTime);
      });

      step("mostra cada terminal por si, sem abri-lo", async () => {
        const [first] = app.sessions();
        rmSync(flag(), { force: true });
        await loop();
        await started(first);
        await keyboard.press("Control+Shift+T");
        await until("segundo terminal", () => clients() === 2);
        const second = app.sessions()[1];
        await until("prompt", () => app.read(`${STATUS}/${second}`));
        await until("primeiro processando", async () => (await image(time(0))) !== idleTime);
        assert.equal(status(second).start, 0);
        await until("segundo parado", async () => (await image(icon(1))) === idleIcon);
        await keyboard.press("Control+Shift+R");
        await surfaces(2);
        await keyboard.type("servidor de desenvolvimento");
        await keyboard.press("Enter");
        await surfaces(1);
        await mouse.move(...OUTSIDE);
        const longName = await image(time(1));
        await keyboard.type("sleep 60\n");
        await started(second);
        await until("dois cronômetros", async () => (await image(time(1))) !== longName);
        await app.screenshot(name("dois-processando"));

        // A confirmação percebe um laço só com comandos internos.
        await keyboard.press("Control+Tab");
        await keyboard.press("Control+Shift+W");
        await surfaces(2);
        await keyboard.press("Escape");
        await surfaces(1);
        await endLoop(first);
        await keyboard.press("Control+Shift+W");
        await until("fechado sem perguntar", () => app.sessions().length === 1);
        await until("estado apagado", () => !existsSync(path.join(app.dir, STATUS, first)));
      });

      step("some enquanto outro shell está aberto dentro do terminal", async () => {
        const [id] = app.sessions();
        await keyboard.press("Control+C");
        await finished(id);
        await until("ícone de parado", async () => (await image(icon(0))) === idleIcon);
        await keyboard.type("bash\n");
        await started(id);
        await until("sem indicador", async () => ![idleIcon, busyIcon].includes(await image(icon(0))));
        await app.screenshot(name("outro-shell"));
        await keyboard.type("exit\n");
        await finished(id);
        await until("ícone de parado", async () => (await image(icon(0))) === idleIcon);
      });
    }

    step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
  });
}
