// Ponteiro em um KWin sem tela. O Broadway não implementa arrastar e soltar: o GTK aborta ao começar.
import { readFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { until } from "./app.mjs";

const LEFT_BUTTON = 0x110;
// Objetos do protocolo Wayland: os números são escolhidos por quem conecta.
const [DISPLAY, REGISTRY, FAKE_INPUT] = [1, 2, 3];

const uint = (value) => {
  const data = Buffer.alloc(4);
  data.writeUInt32LE(value);
  return data;
};
const fixed = (value) => uint(Math.round(value * 256));
const string = (text) => {
  const data = Buffer.from(`${text}\0`);
  return Buffer.concat([uint(data.length), data, Buffer.alloc(-data.length & 3)]);
};

/** Inicia o KWin e faz a próxima abertura do programa usar a tela dele. */
export async function startKwin(app) {
  const socket = path.join(app.dir, "wayland");
  const args = ["--virtual", "--width", "1000", "--height", "650", "--no-lockscreen", "--no-global-shortcuts"];
  const kwin = app.run("dbus-run-session", ["--", "kwin_wayland", ...args, "--socket", socket], {
    KWIN_WAYLAND_NO_PERMISSION_CHECKS: "1",
  });
  const connection = await until("KWin no ar", () => {
    if (kwin.exitCode !== null) throw new Error("o KWin não iniciou");
    return new Promise((resolve) => {
      const attempt = net.connect(socket);
      attempt.on("connect", () => resolve(attempt)).on("error", () => resolve(null));
    });
  });

  let received = Buffer.alloc(0);
  connection.on("data", (data) => (received = Buffer.concat([received, data])));
  const send = (object, opcode, ...fields) => {
    const body = Buffer.concat(fields);
    connection.write(Buffer.concat([uint(object), uint(((body.length + 8) << 16) | opcode), body]));
  };
  const name = "org_kde_kwin_fake_input";
  send(DISPLAY, 1, uint(REGISTRY));
  // O anúncio traz, antes do nome da interface, o número dela e o tamanho do nome.
  const index = await until("ponteiro simulado", () => {
    const at = received.indexOf(`${name}\0`);
    return at >= 8 && received.readUInt32LE(at - 8);
  });
  send(REGISTRY, 0, uint(index), string(name), uint(4), uint(FAKE_INPUT));
  send(FAKE_INPUT, 0, string("surubash-e2e"), string("teste"));

  const move = (x, y) => send(FAKE_INPUT, 9, fixed(x), fixed(y));
  const button = (pressed) => send(FAKE_INPUT, 2, uint(LEFT_BUTTON), uint(Number(pressed)));
  return {
    env: { GDK_BACKEND: "wayland", WAYLAND_DISPLAY: socket },
    async drag([x, y], [toX, toY]) {
      move(x, y);
      button(true);
      // O GTK só começa a arrastar 100 ms depois do clique.
      await sleep(150);
      for (let step = 1; step <= 10; step++) {
        move(x + ((toX - x) * step) / 10, y + ((toY - y) * step) / 10);
        await sleep(20);
      }
      await sleep(100);
      button(false);
    },
  };
}
