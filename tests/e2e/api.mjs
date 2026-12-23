// Imita a API de mensagens, para o Claude de verdade rodar sem credenciais nem rede.
import http from "node:http";
import { setTimeout as sleep } from "node:timers/promises";

/** Último texto digitado pela pessoa, com um destes verbos. O Claude acrescenta lembretes em blocos próprios. */
function prompt(messages, verbs = /^(espere|execute|pergunte|falhe|diga|gaste) /) {
  const texts = messages
    .filter(({ role }) => role === "user")
    .flatMap(({ content }) => (typeof content === "string" ? [content] : content.map(({ text }) => text ?? "")));
  return texts.findLast((text) => verbs.test(text)) ?? "";
}

/** `espere N` demora N segundos, `execute X` pede o comando X, `pergunte X` faz uma pergunta, `falhe` dá erro
 * e `gaste N` ocupa N tokens do contexto, até o próximo. */
function answer({ messages, tools = [] }) {
  const text = [{ type: "text", text: "resposta pronta" }];
  const last = messages.at(-1).content;
  if (!tools.length || (Array.isArray(last) && last.some(({ type }) => type === "tool_result"))) return text;
  const [, verb, rest] = prompt(messages).match(/^(\w+) (.*)/s) ?? [];
  const use = (name, input) => [{ type: "tool_use", id: `toolu_${Date.now()}`, name, input }];
  if (verb === "execute") return use("Bash", { command: rest, description: "teste" });
  if (verb !== "pergunte") return text;
  const options = ["azul", "verde"].map((label) => ({ label, description: label }));
  return use("AskUserQuestion", { questions: [{ question: rest, header: "Cor", options, multiSelect: false }] });
}

/** Devolve o endereço e os pedidos recebidos. */
export async function startApi() {
  const requests = [];
  const server = http.createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    if (!request.url.startsWith("/v1/messages") || request.url.includes("count_tokens")) {
      response.writeHead(200, { "content-type": "application/json" }).end('{"input_tokens":10}');
      return;
    }
    const message = JSON.parse(body);
    requests.push(message);
    if (message.tools?.length && prompt(message.messages).startsWith("falhe")) {
      const error = { type: "invalid_request_error", message: "falha de teste" };
      response.writeHead(400, { "content-type": "application/json" }).end(JSON.stringify({ type: "error", error }));
      return;
    }
    const content = answer(message);
    const seconds = message.tools?.length ? prompt(message.messages).match(/^espere ([\d.]+)/)?.[1] : 0;
    const stop_reason = content[0].type === "text" ? "end_turn" : "tool_use";
    const spent = message.tools?.length ? prompt(message.messages, /^gaste /).match(/\d+/)?.[0] : undefined;
    // Sem `gaste`, não há leitura do contexto, e a linha do agente só muda com o estado.
    const usage = { input_tokens: Number(spent ?? 0), output_tokens: 5 };
    const base = { id: `msg_${Date.now()}`, type: "message", role: "assistant", model: message.model, usage };
    if (!message.stream) {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({ ...base, content, stop_reason, stop_sequence: null }));
      return;
    }
    response.writeHead(200, { "content-type": "text/event-stream" });
    const send = (type, data) => response.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`);
    send("message_start", { message: { ...base, content: [], stop_reason: null, stop_sequence: null } });
    await sleep((seconds ?? 0) * 1000, undefined, { ref: false });
    for (const [index, block] of content.entries()) {
      const isText = block.type === "text";
      const start = isText ? { type: "text", text: "" } : { ...block, input: {} };
      const delta = isText
        ? { type: "text_delta", text: block.text }
        : { type: "input_json_delta", partial_json: JSON.stringify(block.input) };
      send("content_block_start", { index, content_block: start });
      send("content_block_delta", { index, delta });
      send("content_block_stop", { index });
    }
    send("message_delta", { delta: { stop_reason, stop_sequence: null }, usage: { output_tokens: 5 } });
    send("message_stop", {});
    response.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${server.address().port}`, requests, stop: () => server.close().closeAllConnections() };
}
