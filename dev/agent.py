#!/usr/bin/env python3
"""Свой агент для стенда вместо Claude Code и Codex: ACP по stdio, инструменты приложения по MCP.
Слова сообщения выбирают ответ: «нарисуй» — заказ картинки, «собери» — версия, «сам» — просит разрешение
на свой инструмент, «долго» — молчит минуту, «не вошёл» — отказ входа.
Пока есть файл /tmp/stand-agent-logged-out, вход не выполнен; «Войти» его убирает."""
import json, os, subprocess, sys, time
from pathlib import Path

# Так приложение спрашивает Codex о чужих MCP-серверах перед запуском.
if "mcp" in sys.argv[1:]:
    print("[]")
    sys.exit()

HOME = Path.home()
ISOLATED = HOME.parent.name == "acp" and HOME.name in ("agy", "grok", "muse")
LOGGED_OUT = HOME / "stand-agent-logged-out" if ISOLATED else "/tmp/stand-agent-logged-out"
# Пока есть этот файл, программа стартует 30 секунд, как при первом скачивании.
SLOW = HOME / "stand-agent-slow" if ISOLATED else "/tmp/stand-agent-slow"


def log_in():
    time.sleep(3)
    if os.path.exists(LOGGED_OUT):
        os.remove(LOGGED_OUT)


if "--cli" in sys.argv[1:]:
    log_in()
    sys.exit()

bridge = None
model = "default"
MODELS = [("default", "Default (recommended)"), ("opus", "Opus 5.6"), ("sonnet", "Sonnet 5.6"),
          ("haiku", "Haiku 5.5")]


def config():
    return [{"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
             "options": [{"value": value, "name": name} for value, name in MODELS]}]


def send(out, message):
    out.write(json.dumps({"jsonrpc": "2.0", **message}, ensure_ascii=False) + "\n")
    out.flush()


def read(source):
    line = source.readline()
    if not line:
        sys.exit()
    return json.loads(line)


class Tools:
    def __init__(self, server):
        env = os.environ | {item["name"]: item["value"] for item in server["env"]}
        self.process = subprocess.Popen([server["command"], *server["args"]], env=env, text=True,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.id = 0
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "stand", "version": "1"}})
        send(self.process.stdin, {"method": "notifications/initialized"})

    def ask(self, method, params):
        self.id += 1
        send(self.process.stdin, {"id": self.id, "method": method, "params": params})
        while True:
            answer = read(self.process.stdout)
            if answer.get("id") == self.id:
                return answer.get("result") or {"isError": True, "content": [{"type": "text", "text": str(answer)}]}

    def call(self, name, arguments):
        result = self.ask("tools/call", {"name": name, "arguments": arguments})
        return "\n".join(part.get("text", "(картинка)") for part in result["content"])


def say(session, text):
    send(sys.stdout, {"method": "session/update", "params": {"sessionId": session, "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}}})


def late(session="stand"):
    """Как настоящий адаптер: уведомление вдогонку ответу. Приложение уже закрыло канал — выходим с ошибкой."""
    time.sleep(0.3)
    send(sys.stdout, {"method": "session/update", "params": {"sessionId": session, "update": {
        "sessionUpdate": "available_commands_update", "availableCommands": []}}})


def last_said(prompt):
    texts = [part.get("text", "") for part in prompt]
    at = max(i for i, text in enumerate(texts) if text.startswith("\nЧеловек:"))
    # Сообщение с картинками идёт частями: слова тогда в следующей за подписью.
    said = texts[at].removeprefix("\nЧеловек:").strip() or texts[at + 1]
    return said.split("\n")[0].lower()


def answer(session, said):
    if "долго" in said:
        time.sleep(60)
    if "нарисуй" in said:
        say(session, "Рисую. ")
        say(session, bridge.call("make_image", {"kind": "photo", "prompt": "winter scarf", "name": "photo",
                                                "format": "post", "about": "синий шарф на снегу"}))
    elif "собери" in said:
        say(session, "Собираю. ")
        scene = {"format": "post", "slides": [{"texts": [{"text": "Свой агент", "size": 0.09, "y": 0.4}]}]}
        say(session, bridge.call("build", {"note": "от своего агента", "scene": scene,
                                           "caption": "Подпись своего агента", "comment": ""}))
    elif "сам" in said:
        send(sys.stdout, {"id": 100, "method": "session/request_permission", "params": {
            "sessionId": session, "toolCall": {"toolCallId": "1", "title": "rm -rf ~"},
            "options": [{"optionId": "yes", "name": "Да", "kind": "allow_once"},
                        {"optionId": "no", "name": "Нет", "kind": "reject_once"}]}})
        outcome = read(sys.stdin)["result"]["outcome"]
        say(session, f"На разрешение ответили: {outcome.get('optionId', outcome['outcome'])}.")
    else:
        count = len(bridge.ask("tools/list", {})["tools"])
        say(session, f"Отвечает свой агент, модель: {model}, инструментов: {count}.")


while True:
    message = read(sys.stdin)
    method, params, id = message.get("method"), message.get("params", {}), message.get("id")
    if method == "initialize":
        if os.path.exists(SLOW):
            time.sleep(30)
        send(sys.stdout, {"id": id, "result": {"protocolVersion": 1, "agentCapabilities": {
            "promptCapabilities": {"image": True}}, "authMethods": []}})
    elif method == "auth/status":
        state = {"state": "unauthenticated"} if os.path.exists(LOGGED_OUT) else {
            "state": "authenticated", "accounts": [{"label": "Max", "email": "stand@example.com"}]}
        send(sys.stdout, {"id": id, "result": state})
    elif method == "authenticate":
        log_in()
        send(sys.stdout, {"id": id, "result": {}})
        late()
    elif method == "session/new":
        if os.path.exists(LOGGED_OUT):
            send(sys.stdout, {"id": id, "error": {"code": -32000, "message": "Authentication required"}})
            continue
        model = "default"
        bridge = Tools(params["mcpServers"][0])
        send(sys.stdout, {"id": id, "result": {"sessionId": "stand", "configOptions": config(), "modes": {
            "currentModeId": "read-only", "availableModes": [{"id": "read-only", "name": "Read only"}]}}})
        late()
    elif method == "session/set_config_option":
        model = params["value"]
        send(sys.stdout, {"id": id, "result": {"configOptions": config()}})
    elif method == "session/set_mode":
        send(sys.stdout, {"id": id, "result": {}})
    elif method == "session/prompt":
        said = last_said(params["prompt"])
        if "не вошёл" in said:
            send(sys.stdout, {"id": id, "error": {"code": -32000, "message": "Authentication required"}})
            continue
        answer(params["sessionId"], said)
        send(sys.stdout, {"id": id, "result": {"stopReason": "end_turn"}})
        late()
