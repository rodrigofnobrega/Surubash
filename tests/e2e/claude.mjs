// Põe o Claude de verdade no ambiente do teste, com a API de api.mjs e sem nada do usuário.
import { existsSync, mkdirSync, readdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { fakeNotifications, until } from "./app.mjs";

const VERSIONS = path.join(homedir(), ".local/share/claude/versions");
const KEY = "sk-ant-teste-ficticia-0000000000";

function find() {
  if (process.env.SURUBASH_E2E_CLAUDE) return process.env.SURUBASH_E2E_CLAUDE;
  if (!existsSync(VERSIONS)) return undefined;
  const [newest] = readdirSync(VERSIONS).sort((a, b) => b.localeCompare(a, "en", { numeric: true }));
  return newest && path.join(VERSIONS, newest);
}

export const CLAUDE = find();

/** Passe a `start` como `prepare`. O hook de `Stop` do usuário escreve em `hook-usuario`. */
export const prepareClaude = (api) => (dir, env) => {
  fakeNotifications(dir);
  for (const folder of ["bin", "projeto", "claude"]) mkdirSync(path.join(dir, folder));
  symlinkSync(CLAUDE, path.join(dir, "bin/claude"));
  Object.assign(env, {
    PATH: `${dir}/bin:${env.PATH}`,
    ANTHROPIC_BASE_URL: api.url,
    ANTHROPIC_API_KEY: KEY,
    DISABLE_AUTOUPDATER: "1",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    BROWSER: "true",
  });
  const project = { hasTrustDialogAccepted: true, hasCompletedProjectOnboarding: true };
  const config = {
    hasCompletedOnboarding: true,
    hasSeenAutoDefaultNudge: true,
    theme: "dark",
    customApiKeyResponses: { approved: [KEY.slice(-20)], rejected: [] },
    projects: { [path.join(dir, "projeto")]: project },
  };
  writeFileSync(path.join(dir, "claude/.claude.json"), JSON.stringify(config));
  const hooks = { Stop: [{ hooks: [{ type: "command", command: `echo fim >> ${dir}/hook-usuario` }] }] };
  const settings = { hooks, permissions: { defaultMode: "default" } };
  writeFileSync(path.join(dir, "claude/settings.json"), JSON.stringify(settings));
};

/** Ações sobre os agentes, por fora da janela. */
export function agents(app) {
  const record = (id) => {
    try {
      return JSON.parse(app.read(`data/surubash/agent/${id}`));
    } catch {
      return {};
    }
  };
  const send = (id, ...keys) => app.tmux("send-keys", "-t", `=${id}:`, ...keys);
  const type = async (id, text) => {
    send(id, "-l", text);
    await until(`"${text}" na tela`, () => app.screen(id).includes(text.slice(0, 40)));
    send(id, "Enter");
  };
  return {
    record,
    send,
    type,
    shell: (id) => app.read(`data/surubash/status/${id}`).trimEnd().split("\x1f"),
    isWaiting: (id) => Boolean(record(id).waiting),
    isIdle: (id) => Boolean(record(id).session) && !record(id).turn && !record(id).waiting,
    isRunning: (id) => Boolean(record(id).turn) && !record(id).waiting,
    async open(id, command = "claude") {
      await until("prompt", () => app.read(`data/surubash/status/${id}`).split("\x1f").length >= 7);
      await type(id, `cd ${app.dir}/projeto; ${command}`);
      await until("Claude aberto", () => record(id).session && /shortcuts|manual mode/.test(app.screen(id)), 20_000);
    },
    /** Envia uma mensagem e espera o turno começar. */
    async say(id, text) {
      const before = JSON.stringify(record(id).turn ?? null);
      await type(id, text);
      await until(`turno de "${text}"`, () => record(id).turn && JSON.stringify(record(id).turn) !== before);
    },
    async leave(id) {
      await until("Claude parado", () => !record(id).turn);
      send(id, "C-u");
      send(id, "C-d");
      send(id, "C-d");
      await until("Claude fechado", () => record(id).session === "" && !app.read(`data/surubash/status/${id}`).split("\x1f")[1]);
    },
    notifications: () =>
      app
        .read("notificacoes.jsonl")
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line)),
  };
}
