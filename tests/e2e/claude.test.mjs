import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { startApi } from "./api.mjs";
import { WINDOW_CLOSE, start, until } from "./app.mjs";
import { CLAUDE, agents, prepareClaude } from "./claude.mjs";

const TERMINAL = [600, 400];

describe("estado dos agentes Claude", { skip: !CLAUDE && "sem o Claude instalado" }, () => {
  let api, app, ui, keyboard, mouse;
  let shell, one, two;
  // A barra lateral, sem os botões do alto.
  const sidebar = async () =>
    (await app.page.screenshot({ clip: { x: 14, y: 100, width: 206, height: 160 } })).toString("base64");
  const changes = (what, before) => until(what, async () => (await sidebar()) !== before);
  const isAsking = (id) => app.screen(id).includes("Do you want to proceed?");
  const notified = () => ui.notifications().filter(({ title }) => title);
  const newTerminal = async () => {
    const old = app.sessions();
    await keyboard.press("Control+Shift+T");
    await until("terminal novo", () => app.sessions().length === old.length + 1);
    return app.sessions().find((id) => !old.includes(id));
  };

  let broken = false;
  const step = (title, run) =>
    test(title, async (context) => {
      if (broken) return context.skip("uma etapa anterior falhou");
      try {
        await run();
      } catch (error) {
        broken = true;
        await app.screenshot("claude-falha");
        console.error(app.sessions().map((id) => `${app.screen(id).trim()}\n${JSON.stringify(ui.record(id))}`).join("\n"));
        throw error;
      }
    });

  before(async () => {
    api = await startApi();
    app = await start({ prepare: prepareClaude(api) });
    ui = agents(app);
    ({ keyboard, mouse } = app.page);
    [shell] = app.sessions();
    await mouse.click(...TERMINAL);
    one = await newTerminal();
    two = await newTerminal();
  });
  after(async () => {
    await app?.stop();
    api?.stop();
  });

  let settings, idle;
  step("identifica o agente, conta o turno e volta para parado", async () => {
    settings = app.read("claude/settings.json");
    const common = await sidebar();
    await ui.open(one);
    await changes("linha do agente", common);
    await app.screenshot("claude-parado");
    assert.ok(ui.isIdle(one));
    // Espera o fim dos redesenhos.
    await sleep(300);
    idle = await sidebar();
    await ui.say(one, "espere 3 s");
    await changes("processando", idle);
    await app.screenshot("claude-processando");
    await until("fim do turno", () => ui.isIdle(one));
    await until("parado", async () => (await sidebar()) === idle);
    await until("hook do usuário", () => app.read("hook-usuario") === "fim\n");
  });

  step("interromper muda para parado", async () => {
    await ui.say(one, "espere 60 s");
    await sleep(500);
    ui.send(one, "Escape");
    await until("parado", () => ui.isIdle(one));
    await until("linha parada", async () => (await sidebar()) === idle);
    // O Claude devolve a mensagem interrompida ao campo.
    ui.send(one, "C-u");
    assert.equal(notified().length, 0);
  });

  step("um pedido de permissão avisa, e a resposta volta para processando", async () => {
    await ui.say(one, "execute sleep 4; touch pronto");
    await until("esperando", () => ui.isWaiting(one));
    await until("notificação", () => notified().length === 1);
    assert.deepEqual([notified()[0].title, notified()[0].body], ["Terminal 2: Claude", "Esperando a sua resposta"]);
    await changes("linha esperando", idle);
    await app.screenshot("claude-esperando");

    await keyboard.press("Control+Shift+Tab");
    await until("notificação retirada", () => ui.notifications().some(({ closed }) => closed === notified()[0].id));
    await until("pergunta na tela", () => /❯ 1\. Yes/.test(app.screen(one)));
    await keyboard.press("ArrowDown");
    await until("navegou", () => /❯ 2\./.test(app.screen(one)));
    await keyboard.press("ArrowUp");
    await until("voltou", () => /❯ 1\./.test(app.screen(one)));
    assert.ok(ui.isWaiting(one), "as setas só navegam");
    // Um número no comentário da resposta, aberto com Tab, não responde nada.
    await keyboard.press("Tab");
    await keyboard.type("1 comentario");
    await until("comentário", () => app.screen(one).includes("1 comentario"));
    await sleep(1500);
    assert.ok(isAsking(one) && ui.isWaiting(one), "a pergunta continua aberta");
    await app.screenshot("claude-comentario");
    const waiting = await sidebar();
    await keyboard.press("Enter");
    // Antes de a ferramenta terminar, que é quando vem o próximo hook.
    await until("processando", () => ui.isRunning(one), 2000);
    await changes("linha processando", waiting);
    assert.ok(ui.isRunning(one));
    await app.screenshot("claude-aprovado");
    await until("fim do turno", () => ui.isIdle(one));

    // O Claude ignora a tecla que chega junto com a pergunta. Aceita ou não, o estado segue a tela.
    await ui.say(one, "execute sleep 4; touch outro");
    await until("pergunta na tela", () => isAsking(one));
    await keyboard.press("Enter");
    await sleep(1500);
    assert.equal(ui.isWaiting(one), isAsking(one));
    if (isAsking(one)) await keyboard.press("Enter");
    await until("processando", () => ui.isRunning(one), 2000);
    assert.ok(!isAsking(one));
    await until("fim do turno", () => ui.isIdle(one));

    // Em foco, uma pergunta não avisa. Recusar também tira a espera.
    await ui.say(one, "pergunte qual cor");
    await until("esperando", () => ui.isWaiting(one));
    await until("pergunta na tela", () => app.screen(one).includes("azul"));
    ui.send(one, "Escape");
    await until("parado", () => ui.isIdle(one));
    ui.send(one, "C-u");
    assert.equal(notified().length, 1);

    // Fechar um agente parado também pede confirmação.
    await keyboard.press("Control+Shift+W");
    await until("confirmação", async () => (await app.surfaces()) === 2);
    await app.screenshot("claude-fechar");
    await keyboard.press("Escape");
    await until("cancelado", async () => (await app.surfaces()) === 1);
    assert.ok(ui.isIdle(one));
  });

  step("dois agentes na mesma pasta são independentes, e --settings do usuário vale", async () => {
    const hook = { type: "command", command: `echo opcao >> ${app.dir}/hook-opcao` };
    const option = JSON.stringify({ hooks: { Stop: [{ hooks: [hook] }] } });
    await ui.open(two, `claude --settings '${option}'`);
    assert.notEqual(ui.record(one).session, ui.record(two).session);
    await ui.say(one, "espere 11 s");
    await ui.say(two, "diga oi");
    await until("hook da opção", () => app.read("hook-opcao") === "opcao\n");
    await until("segundo parado", () => ui.isIdle(two));
    assert.ok(ui.isRunning(one));
  });

  step("o fim de um turno longo avisa fora de foco, e sair do Claude não avisa de novo", async () => {
    await keyboard.press("Control+Tab");
    await until("notificação", () => notified().length === 2, 20_000);
    assert.equal(notified()[1].title, "Terminal 2: Claude");
    assert.match(notified()[1].body, /^Concluído em 0:1\d$/);
    await app.screenshot("claude-feito");
    await ui.leave(one);
    assert.equal(ui.shell(one)[7], "-", "a sessão passou de 10 segundos");
    await sleep(500);
    assert.equal(notified().length, 2);
    await app.screenshot("claude-saiu");
  });

  step("morto sem aviso, o terminal volta ao indicador comum", async () => {
    const { process: claude } = ui.record(two);
    const open = await sidebar();
    process.kill(claude.id, "SIGKILL");
    await until("shell de volta", () => ui.shell(two)[1] === "");
    // O modo de mouse do Claude continua ligado, e o ponteiro escreve algo como `35;40;17M`.
    await until("prompt", () => /%[\s\d;<Mm]*$/.test(app.screen(two)));
    await changes("linha comum", open);
    await app.screenshot("claude-morto");
    assert.equal(notified().length, 2);
  });

  step("outros usos do Claude não viram agente", async () => {
    const before = ui.record(shell);
    const run = async (command) => {
      await ui.type(shell, command);
      await until(command, () => ui.shell(shell)[6] === command && !ui.shell(shell)[1], 20_000);
      return Number(ui.shell(shell)[5]);
    };
    const out = `> ${app.dir}/saida`;
    assert.equal(await run(`claude --version ${out}`), 0);
    assert.match(app.read("saida"), /Claude Code/);
    assert.equal(await run(`claude plugin list --json ${out}`), 0);
    JSON.parse(app.read("saida"));
    assert.equal(await run(`echo ola | claude -p 'diga oi' ${out}`), 0);
    assert.equal(app.read("saida"), "resposta pronta\n");
    assert.equal(await run("claude --opcao-que-nao-existe"), 1);
    assert.deepEqual(ui.record(shell), before);
    assert.equal(app.read("claude/settings.json"), settings);
  });

  step("um turno que termina com o programa fechado só aparece destacado", async () => {
    await ui.open(one);
    const seen = () => app.read(`data/surubash/seen/${one}.claude`);
    const old = seen();
    await keyboard.press("Control+Shift+Tab");
    await until("turno anterior visto", () => seen() !== old);
    await keyboard.press("Control+Shift+Tab");
    await mouse.move(...TERMINAL);
    await sleep(300);
    const parked = await sidebar();
    const last = seen();
    await ui.say(one, "espere 11 s");
    await mouse.click(...WINDOW_CLOSE);
    await app.waitExit();
    await until("fim do turno", () => ui.isIdle(one), 20_000);
    await app.open();
    await mouse.move(...TERMINAL);
    await until("terminais", () => app.tmux("list-clients").split("\n").length === 3);
    await sleep(1000);
    assert.notEqual(await sidebar(), parked);
    assert.equal(seen(), last);
    await app.screenshot("claude-reaberto");
    assert.equal(notified().length, 2);
    assert.equal(ui.record(one).last.code, 0);
  });

  step("não gera avisos do GTK", () => assert.deepEqual(app.warnings(), []));
});
