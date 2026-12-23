// Sobe o programa em um navegador (Broadway), sem tocar em nada do usuário.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright";

const DISPLAY = Number(process.env.SURUBASH_E2E_DISPLAY ?? 102);
const PORT = Number(process.env.SURUBASH_E2E_PORT ?? 8080 + DISPLAY);
export const BINARY = path.resolve(import.meta.dirname, "../../target/debug/surubash");
const SCREENSHOTS = path.join(import.meta.dirname, "capturas");

// Posições na janela do Broadway, que abre sempre no mesmo lugar e tamanho.
// As medidas das linhas vêm de assets/theme/base.css.
export const WINDOW_CLOSE = [994, 31];
export const ROW_HEIGHT = 30;
export const ROW_STEP = 32;
/** Centro vertical de uma linha da barra lateral. */
export const rowY = (index) => 119 + ROW_STEP * index;
export const row = (index) => [100, rowY(index)];
export const rowClose = (index) => [213, rowY(index)];

/** Espera `check` devolver um valor verdadeiro e o devolve. */
export async function until(what, check, timeout = 10_000) {
  const limit = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > limit) throw new Error(`tempo esgotado: ${what}`);
    await sleep(50);
  }
}

function portIsOpen() {
  return new Promise((resolve) => {
    const socket = net.connect(PORT, "127.0.0.1");
    socket.on("connect", () => resolve(true)).on("error", () => resolve(false));
    socket.on("connect", () => socket.destroy());
  });
}

/** Notificações recebidas, uma por linha. */
export const NOTIFICATIONS = "notificacoes.jsonl";

/** O barramento do teste inicia o serviço falso na primeira notificação, no lugar do serviço do sistema. */
export function fakeNotifications(dir) {
  const services = path.join(dir, "data/dbus-1/services");
  mkdirSync(services, { recursive: true });
  const script = path.join(import.meta.dirname, "notificacoes.py");
  const name = "org.freedesktop.Notifications";
  const service = `[D-BUS Service]\nName=${name}\nExec=/usr/bin/python3 "${script}" "${path.join(dir, NOTIFICATIONS)}"\n`;
  writeFileSync(path.join(services, `${name}.service`), service);
}

/** `prepare` recebe a pasta temporária e o ambiente, que pode alterar, antes de o programa abrir. */
export async function start({ shell = "/bin/zsh", prepare = () => {} } = {}) {
  if (await portIsOpen()) {
    throw new Error(`porta ${PORT} em uso: escolha outro SURUBASH_E2E_DISPLAY`);
  }

  const dir = mkdtempSync(path.join(tmpdir(), "surubash-e2e-"));
  const env = {
    PATH: process.env.PATH,
    LANG: process.env.LANG ?? "C.UTF-8",
    XDG_RUNTIME_DIR: process.env.XDG_RUNTIME_DIR,
    SHELL: shell,
    HOME: dir,
    TMUX_TMPDIR: dir,
    XDG_DATA_HOME: path.join(dir, "data"),
    XDG_CONFIG_HOME: path.join(dir, "config"),
    XDG_CACHE_HOME: path.join(dir, "cache"),
    CLAUDE_CONFIG_DIR: path.join(dir, "claude"),
    GDK_BACKEND: "broadway",
    BROADWAY_DISPLAY: `:${DISPLAY}`,
    GDK_DEBUG: "no-portals",
    GSETTINGS_BACKEND: "memory",
    GTK_A11Y: "none",
  };
  // Sem este arquivo, o zsh abre o assistente de primeira execução.
  writeFileSync(path.join(dir, ".zshrc"), "");
  prepare(dir, env);

  const socketFile = path.join(env.XDG_RUNTIME_DIR, `broadway${DISPLAY + 1}.socket`);
  const log = openSync(path.join(dir, "log"), "a");
  const groups = [];
  const run = (command, args, extra = {}) => {
    const options = { env: { ...env, ...extra }, detached: true, stdio: ["ignore", log, log] };
    const child = spawn(command, args, options);
    child.on("error", (error) => console.error(`${command}: ${error.message}`));
    groups.push(child);
    return child;
  };
  const tmux = (...args) => {
    try {
      const options = { env, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] };
      return execFileSync("tmux", ["-L", "surubash", ...args], options).trim();
    } catch {
      return "";
    }
  };
  const sessions = () =>
    tmux("list-sessions", "-F", "#{session_id} #{session_name}")
      .split("\n")
      .filter(Boolean)
      .map((line) => line.slice(1).split(" "))
      .sort(([a], [b]) => a - b)
      .map(([, id]) => id);

  /** Escopo criado pelo `systemd-run` do programa para o servidor e o salvador. */
  const serverScope = () => {
    const pid = tmux("display", "-p", "#{pid}");
    if (!pid) return [];
    const cgroup = readFileSync(`/proc/${pid}/cgroup`, "utf8").trim();
    return cgroup.match(/run-[^/]+\.scope$/) ?? [];
  };

  // Síncrono, para rodar também em `exit`, quando um teste quebra ou é interrompido.
  const stop = () => {
    process.off("exit", stop);
    const scopes = [...sessions().map((id) => `surubash-${id}*.scope`), ...serverScope()];
    if (scopes.length) {
      try {
        execFileSync("systemctl", ["--user", "--quiet", "stop", ...scopes], { stdio: "ignore" });
      } catch {
        // O escopo já terminou por conta própria.
      }
    }
    for (const { pid } of groups) {
      try {
        process.kill(-pid, "SIGKILL");
      } catch {
        // O grupo já terminou.
      }
    }
    rmSync(socketFile, { force: true });
    rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  };
  process.on("exit", stop);
  for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => process.exit(1));

  const server = run("gtk4-broadwayd", ["--address", "127.0.0.1", "--port", String(PORT), `:${DISPLAY}`]);
  await until("Broadway no ar", async () => {
    if (server.exitCode !== null) throw new Error("o gtk4-broadwayd não iniciou");
    return portIsOpen();
  });
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1100, height: 750 } });
  await page.goto(`http://127.0.0.1:${PORT}/`);

  let program;
  const app = {
    dir,
    env,
    run,
    page,
    tmux,
    sessions,
    /** Só abre o programa, sem esperar um terminal. */
    async launch(binary = BINARY) {
      await until("janela anterior fora da tela", async () => !(await app.surfaces()));
      program = run("dbus-run-session", ["--", binary]);
    },
    async open(binary) {
      await app.launch(binary);
      await until("terminal conectado", () => tmux("list-clients"));
      // O cliente do tmux pode chegar antes da janela, e as teclas se perderiam.
      if (env.GDK_BACKEND === "broadway") await until("janela visível", app.surfaces);
    },
    async waitExit() {
      await until("programa encerrado", () => program.exitCode !== null);
    },
    pid: () => Number(execFileSync("pgrep", ["-x", "-g", String(program.pid), "surubash"])),
    /** Endereço do barramento da janela aberta. */
    bus() {
      const environ = readFileSync(`/proc/${app.pid()}/environ`, "utf8").split("\0");
      const name = "DBUS_SESSION_BUS_ADDRESS=";
      return environ.find((item) => item.startsWith(name)).slice(name.length);
    },
    /** Executa o programa de novo no barramento da janela aberta e devolve o código de saída. */
    async openAgain() {
      const second = run(BINARY, [], { DBUS_SESSION_BUS_ADDRESS: app.bus() });
      await until("segunda execução encerrada", () => second.exitCode !== null);
      return second.exitCode;
    },
    /** Sessão que recebe o que é digitado, ou seja, a do terminal com foco. */
    async typeAndFind(text) {
      await page.keyboard.type(text);
      const found = () => sessions().filter((id) => app.screen(id).includes(text));
      const [id] = await until(`"${text}" em um terminal`, () => found().length && found());
      return id;
    },
    /** Janelas, diálogos e menus visíveis. */
    surfaces: () => page.locator("body > div:visible").count(),
    /** Avisos do GTK. Os de quadro vêm do próprio Broadway. */
    warnings: () =>
      app
        .read("log")
        .split("\n")
        .filter((line) => /\(surubash:\d+\)/.test(line) && !line.includes("gdk_frame_timings")),
    screen: (id) => tmux("capture-pane", "-p", "-t", `=${id}:`),
    read: (file) => {
      try {
        return readFileSync(path.join(dir, file), "utf8");
      } catch {
        return "";
      }
    },
    async screenshot(name) {
      mkdirSync(SCREENSHOTS, { recursive: true });
      await page.screenshot({ path: path.join(SCREENSHOTS, `${name}.png`) });
    },
    async stop() {
      await browser.close();
      stop();
      // O próximo teste usa a mesma porta.
      await until("Broadway encerrado", async () => !(await portIsOpen()));
    },
  };
  await app.open();
  return app;
}
