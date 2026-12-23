import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { WINDOW_CLOSE, row, rowClose, start, until } from "./app.mjs";

const NEW_BUTTON = [210, 74];
// Só os nomes: o Broadway às vezes deixa de redesenhar o ícone de fechar.
const NAMES = { x: 14, y: 100, width: 175, height: 550 };

for (const shell of ["/bin/zsh", "/bin/bash"]) {
  describe(`terminais com ${shell}`, () => {
    let app, keyboard, mouse;
    const name = (text) => `${path.basename(shell)}-${text}`;
    const count = (expected) =>
      until(`${expected} terminais`, () => app.sessions().length === expected);
    const surfaces = (expected) =>
      until(`${expected} janelas visíveis`, async () => (await app.surfaces()) === expected);
    const command = (id) => app.tmux("display", "-p", "-t", `=${id}:`, "#{pane_current_command}");
    const cursorLine = (id) => {
      const row = Number(app.tmux("display", "-p", "-t", `=${id}:`, "#{cursor_y}"));
      return app.screen(id).split("\n")[row]?.trim() ?? "";
    };
    /** Descarta o texto digitado. O shell perde as teclas que chegam antes de ele tratar o sinal. */
    const discardTyped = async (id) => {
      const typed = cursorLine(id);
      await keyboard.press("Control+C");
      await until("prompt novo", () => ![typed, ""].includes(cursorLine(id)));
    };
    const alive = (pid) => existsSync(`/proc/${pid}`);
    const sidebar = async () => {
      // Tira o ponteiro da barra, para o realce da linha não mudar a imagem.
      await mouse.move(600, 500);
      const image = await app.page.screenshot({ clip: NAMES });
      return createHash("sha1").update(image).digest("hex");
    };
    /** Espera a barra lateral parar de mudar e devolve um resumo da imagem dela. */
    const settledSidebar = async () => {
      let last = await sidebar();
      let equal = 0;
      await until("barra lateral estável", async () => {
        const now = await sidebar();
        equal = now === last ? equal + 1 : 0;
        last = now;
        return equal === 5;
      });
      return last;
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
          await app.screenshot(name("falha"));
          throw error;
        }
      });

    before(async () => {
      app = await start({ shell });
      ({ keyboard, mouse } = app.page);
    });
    after(() => app?.stop());

    step("abre por atalho e por botão, com o shell padrão e o foco nele", async () => {
      await count(1);
      await keyboard.press("Control+Shift+T");
      await count(2);
      assert.equal(await app.typeAndFind("atalho"), app.sessions()[1]);
      await mouse.click(...NEW_BUTTON);
      await count(3);
      assert.equal(await app.typeAndFind("botao"), app.sessions()[2]);
      for (const id of app.sessions()) {
        await until("shell padrão", () => command(id) === path.basename(shell));
        await until("prompt", () => app.screen(id));
      }
      await app.screenshot(name("tres-terminais"));
    });

    step("alterna por clique e por teclado", async () => {
      const [first, second, third] = app.sessions();
      await mouse.click(...row(0));
      assert.equal(await app.typeAndFind("clique"), first);
      await keyboard.press("Control+Tab");
      assert.equal(await app.typeAndFind("proximo"), second);
      await keyboard.press("Control+Shift+Tab");
      assert.equal(await app.typeAndFind("anterior"), first);
      await keyboard.press("Control+Shift+Tab");
      assert.equal(await app.typeAndFind("volta"), third);
    });

    step("o foco no botão de fechar da linha selecionada é visível", async () => {
      const [x, y] = rowClose(2);
      // Só o lado esquerdo do botão, longe do contorno da própria linha. No tema claro, o
      // contorno precisa ser escuro: um branco também mudaria a imagem, sem ser visto.
      const darkest = async () => {
        const image = await app.page.screenshot({ clip: { x: x - 15, y: y - 6, width: 6, height: 12 } });
        return app.page.evaluate(async (data) => {
          const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
          canvas.drawImage(bitmap, 0, 0);
          return Math.min(...canvas.getImageData(0, 0, bitmap.width, bitmap.height).data);
        }, image.toString("base64"));
      };
      await keyboard.press("Control+Shift+L");
      await settledSidebar();
      assert.ok((await darkest()) > 200, "sem contorno antes do foco");
      await keyboard.press("Tab");
      await until("contorno no botão", async () => (await darkest()) < 100);
      await mouse.click(...row(2));
      assert.equal(await app.typeAndFind("foco"), app.sessions()[2]);
    });

    step("renomeia por atalho e pelo menu, sem mudar o identificador", async () => {
      const ids = app.sessions();
      const original = await settledSidebar();

      for (const [text, key] of [["descartado", "Escape"], ["   ", "Enter"]]) {
        await keyboard.press("Control+Shift+R");
        await surfaces(2);
        await keyboard.type(text);
        await keyboard.press(key);
        await surfaces(1);
        assert.equal(await settledSidebar(), original);
      }

      await keyboard.press("Control+Shift+R");
      await surfaces(2);
      await keyboard.type("api: =a.b <i>x</i> $(id)");
      await keyboard.press("Enter");
      await surfaces(1);
      const renamed = await settledSidebar();
      assert.notEqual(renamed, original);
      assert.equal(await app.typeAndFind("renomeado"), ids[2]);

      const [x, y] = row(0);
      await mouse.click(x, y, { button: "right" });
      await surfaces(2);
      await mouse.click(x + 50, y + 30);
      await until("campo no lugar do menu", async () => (await sidebar()) !== renamed);
      await keyboard.type("servidor");
      await keyboard.press("Enter");
      await surfaces(1);
      assert.equal(await app.typeAndFind("pelomenu"), ids[0]);
      assert.notEqual(await settledSidebar(), renamed);
      await app.screenshot(name("renomeados"));

      await mouse.click(x, y, { button: "right" });
      await surfaces(2);
      await keyboard.press("Escape");
      await surfaces(1);
      assert.equal(await app.typeAndFind("menufechado"), ids[0]);
      assert.deepEqual(app.sessions(), ids);
    });

    step("não toma as teclas do shell e do Claude", async () => {
      const [id] = app.sessions();
      await discardTyped(id);
      await keyboard.type("clear; stty raw -echo; echo pronto; head -c 13 | cat -v; stty sane\n");
      await until("leitura das teclas", () => app.screen(id).startsWith("pronto"));
      const keys = ["Control+C", "Control+R", "Control+T", "Control+W", "Alt+b", "Shift+Tab", "Tab", "F2"];
      for (const key of keys) await keyboard.press(key);
// O Tab aparece como espaço em branco na tela.
      const received = /\^C\^R\^T\^W\^\[b\^\[\[Z\s+\^\[OQ/;
      await until("teclas entregues", () => received.test(app.screen(id)));
      assert.equal(app.sessions().length, 3);
    });

    step("fecha sem perguntar um terminal parado", async () => {
      const [first, second, third] = app.sessions();
      const pid = app.tmux("display", "-p", "-t", `=${second}:`, "#{pane_pid}");
      writeFileSync(path.join(app.dir, "data/surubash/history", second), "histórico");
      await mouse.click(...rowClose(1));
      await count(2);
      await until("shell encerrado", () => !alive(pid));
      assert.deepEqual(app.sessions(), [first, third]);
      await until("histórico apagado", () => !app.read(`data/surubash/history/${second}`));
      assert.equal(await app.typeAndFind("focomantido"), first);
    });

    step("pede confirmação com comando em execução e encerra todos os processos", async () => {
      const [first, third] = app.sessions();
      const ignoreSignals = "trap '' HUP TERM INT; echo $$ >> $1; for _ in $(seq 60); do sleep 1; done";
      const script = path.join(app.dir, "surdo.sh");
      writeFileSync(script, ignoreSignals);
      await discardTyped(first);
      await keyboard.type(`(setsid sh ${script} ${app.dir}/pids &); sh ${script} ${app.dir}/pids\n`);
      const pids = () => app.read("pids").split("\n").filter(Boolean);
      await until("processos iniciados", () => pids().length === 2);

      await keyboard.press("Control+Shift+W");
      await surfaces(2);
      await app.screenshot(name("confirmacao"));
      await keyboard.press("Escape");
      await surfaces(1);
      assert.ok(pids().every(alive));
      assert.deepEqual(app.sessions(), [first, third]);

      await keyboard.press("Control+Shift+W");
      await surfaces(2);
      await keyboard.press("Tab");
      await keyboard.press("Enter");
      await count(1);
      await until("processos encerrados", () => !pids().some(alive));
      assert.deepEqual(app.sessions(), [third]);
      assert.equal(await app.typeAndFind("vizinho"), third);
    });

    step("fechar a janela mantém os terminais, e reabrir os mostra", async () => {
      await keyboard.press("Control+Shift+T");
      await count(2);
      const ids = app.sessions();
      await app.typeAndFind("antes");
      await mouse.click(...WINDOW_CLOSE);
      await app.waitExit();
      assert.deepEqual(app.sessions(), ids);

      await app.open();
      await until("terminais reconectados", () => app.tmux("list-clients").split("\n").length === 2);
      assert.deepEqual(app.sessions(), ids);
      assert.ok(app.screen(ids[1]).includes("antes"));
      assert.equal(await app.typeAndFind("depois"), ids[0]);
    });

    step("`exit` tira o terminal da lista, mesmo durante a troca de nome", async () => {
      const [first, second] = app.sessions();
      await discardTyped(first);
      await keyboard.type(`until [ -e ${app.dir}/sair ]; do sleep 0.1; done; exit\n`);
      await keyboard.press("Control+Shift+R");
      await surfaces(2);
      writeFileSync(path.join(app.dir, "sair"), "");
      await count(1);
      await surfaces(1);
      assert.ok(!app.sessions().includes(first));
      assert.equal(await app.typeAndFind("restante"), second);

      await discardTyped(second);
      await keyboard.type("exit\n");
      await count(0);
      await settledSidebar();
      await app.screenshot(name("sem-terminais"));
      await keyboard.press("Control+Shift+T");
      await count(1);
      assert.equal(await app.typeAndFind("denovo"), app.sessions()[0]);
    });

    step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
  });
}
