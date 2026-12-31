#!/usr/bin/env python3
"""Живая проверка в песочнице: вложенный рабочий стол, поддельные сервисы, приложение.

Запускать в контейнере: sh dev/box.sh python3 dev/live.py ...

  up [ДАННЫЕ]         поднять всё с нуля; ДАННЫЕ — имя папки в target/live, по умолчанию new
  restart [ДАННЫЕ]    перезапустить приложение
  do ШАГ ...          'click 100 200' 'click 100 200 2' 'move 1 2' 'drag 1 2 3 4' 'scroll 1 2 3'
                      'type текст' 'key ctrl+comma' 'wait 500' 'shot имя'
  size ШИРИНА ВЫСОТА  размер экрана
  sway КОМАНДА        например '[title="Настройки"] kill'
  log                 вывод приложения
  down                остановить всё
  cloud_down, cloud_up  остановить и снова поднять общий сервер публикации, данные остаются
  call TOOL '{json}' [файл]   любой инструмент wayland-mcp
"""
import base64
import json
import os
import shutil
import socket
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

SOCKET = "/tmp/lasysmm-live.sock"
ROOT = Path(__file__).resolve().parent.parent
LIVE = ROOT / "target/live"
FAKE = "http://127.0.0.1:9100"
SERVER = "http://127.0.0.1:8090"
SERVER_KEY = "server-key-1234567890"
CLOUD = "http://127.0.0.1:8092"


def serve():
    mcp = subprocess.Popen(["wayland-mcp", "--no-indicator", "--sandbox-compositor", "sway"],
                           stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open("/tmp/wayland-mcp.log", "w"), text=True)
    number = 0

    def ask(method, params):
        nonlocal number
        number += 1
        mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params}) + "\n")
        mcp.stdin.flush()
        for line in mcp.stdout:
            answer = json.loads(line)
            if answer.get("id") == number:
                return answer

    ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "live", "version": "1"}})
    mcp.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
    if os.path.exists(SOCKET):
        os.unlink(SOCKET)
    server = socket.socket(socket.AF_UNIX)
    server.bind(SOCKET)
    server.listen()
    while True:
        peer = server.accept()[0]
        with peer, peer.makefile("rw") as stream:
            asked = json.loads(stream.readline())
            stream.write(json.dumps(ask("tools/call", asked)) + "\n")


def ask(tool, arguments=None, path=None):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.connect(SOCKET)
        with peer.makefile("rw") as stream:
            stream.write(json.dumps({"name": tool, "arguments": arguments or {}}) + "\n")
            stream.flush()
            answer = json.loads(stream.readline())
    if "error" in answer:
        sys.exit(json.dumps(answer["error"], ensure_ascii=False))
    texts = []
    for part in answer["result"]["content"]:
        if part["type"] == "text":
            texts.append(part["text"])
        elif part["type"] == "image" and path:
            Path(path).write_bytes(base64.b64decode(part["data"]))
    if answer["result"].get("isError"):
        sys.exit(f"{tool} {arguments}: {' '.join(texts)[:500]}")
    return "\n".join(texts)


def stop(*patterns):
    for pattern in patterns:
        subprocess.run(["pkill", "-f", pattern])


def background(log, *argv, **env):
    with open(LIVE / log, "w") as out:
        subprocess.Popen(argv, cwd=ROOT, env=os.environ | env, stdout=out, stderr=out, start_new_session=True)


def until_ready(url, tries=50):
    for _ in range(tries):
        try:
            urllib.request.urlopen(url)
            return
        except OSError:
            time.sleep(0.2)
    sys.exit(f"{url} не отвечает, смотри логи в {LIVE}")


def up(data="new"):
    down()
    for folder in ("photos", "shots", "bin"):
        (LIVE / folder).mkdir(parents=True, exist_ok=True)
    if not list((LIVE / "photos").glob("*.jpg")):
        for i, start in enumerate((0.3, 0.05, 0.01), 1):
            subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"mandelbrot=s=1080x1350:start_scale={start}",
                            "-frames:v", "1", str(LIVE / f"photos/{i}.jpg")], check=True)
    # Вместо браузера: сразу проходит поддельный вход в Инстаграм.
    browser = LIVE / "bin/xdg-open"
    browser.write_text(f'#!/bin/sh\necho "$1" >> "{LIVE}/opened"\nexec curl -sL -o /dev/null "$1"\n')
    browser.chmod(0o755)
    background("serve.log", sys.executable, __file__, "serve")
    background("fake.err", sys.executable, "dev/fake.py", FAKE_PHOTOS=str(LIVE / "photos"),
               FAKE_LOG=str(LIVE / "fake.log"), FAKE_DELAY=os.getenv("FAKE_DELAY", "1.5"))
    background("server.log", "target/debug/lasysmm-server", LASYSMM_SERVER_KEY=SERVER_KEY, PUBLIC_URL=SERVER,
               LISTEN="127.0.0.1:8090", DATA_DIR=str(LIVE / "srv"), META_APP_ID="1", META_APP_SECRET="s",
               GRAPH_URL=FAKE, DIALOG_URL=FAKE, TICK_SECONDS="3", WAIT_SECONDS="1", RETRY_SECONDS="4")
    cloud_up()
    until_ready(f"{FAKE}/insta")
    until_ready(SERVER)
    for _ in range(50):
        if os.path.exists(SOCKET):
            break
        time.sleep(0.2)
    target = json.loads(ask("sandbox_start", {"width": 1376, "height": 840}))["target"]
    ask("target_select", {"target": target})
    restart(data)


def cloud_up():
    """Общий сервер на месте: Worker с D1 и R2. Без node его нет, а в приложении нет такого выбора."""
    if not (ROOT / "apps/cloud/node_modules").exists() or not shutil.which("npx"):
        return
    cloud = ["npx", "--prefix", "apps/cloud", "wrangler", "--cwd", "apps/cloud"]
    kept = ["--persist-to", str(LIVE / "cloud")]
    subprocess.run([*cloud, "d1", "migrations", "apply", "lasysmm", "--local", *kept], cwd=ROOT, check=True,
                   env=os.environ | {"CI": "1"}, stdout=subprocess.DEVNULL)
    given = {"PUBLIC_URL": CLOUD, "GRAPH_URL": FAKE, "DIALOG_URL": FAKE, "META_APP_ID": "1", "META_CONFIG_ID": "2",
             "META_APP_SECRET": "s", "TOKEN_KEY": base64.b64encode(b"k" * 32).decode(), "LEASE_SECONDS": "10",
             "SETTLE_SECONDS": "6", "RETRY_SECONDS": "3,3,3"}
    background("cloud.log", *cloud, "dev", "--test-scheduled", "--port", "8092", "--inspector-port", "0", *kept,
               "--show-interactive-dev-session=false",
               *(word for name, value in given.items() for word in ("--var", f"{name}:{value}")), CI="1")
    until_ready(CLOUD, 300)
    background("ticks.log", sys.executable, __file__, "ticks")


def cloud_down():
    stop("live.py ticks", "wrangler", "workerd")


def ticks():
    while True:
        try:
            urllib.request.urlopen(f"{CLOUD}/__scheduled?cron=*+*+*+*+*").read()
        except OSError:
            pass
        time.sleep(3)


def restart(data="new"):
    subprocess.run(["pkill", "-x", "lasysmm"])
    time.sleep(0.7)
    folder = LIVE / data
    folder.mkdir(parents=True, exist_ok=True)
    # Новые клиенты ложатся в «Документы» этой папки.
    env = {"HOME": str(LIVE / "home"), "LASYSMM_DATA": str(folder), "LASYSMM_KEYS_FILE": str(folder / "keys.json"), "LASYSMM_LOCAL_PAGES": "1",
           "LASYSMM_OPENROUTER_URL": f"{FAKE}/v1", "LASYSMM_CLOUD_URL": CLOUD if (LIVE / "ticks.log").exists() else "",
           "LASYSMM_BRAVE_URL": FAKE, "LASYSMM_EXA_URL": FAKE,
           "LASYSMM_ACP_PROGRAM": str(ROOT / "dev/agent.py"),
           "PATH": f"{LIVE}/bin:{os.environ['PATH']}", "RUST_LOG": "warn,lasysmm=debug,lasysmm_core=debug",
           "RUST_BACKTRACE": "1"}
    app = json.loads(ask("app_launch", {"argv": [str(ROOT / "target/debug/lasysmm")], "cwd": str(ROOT), "env": env,
                                        "wait_ms": 4000}))
    (LIVE / "app").write_text(app["app_id"])
    print(app["app_id"], app["status"])


def down():
    subprocess.run(["pkill", "-x", "lasysmm"])
    subprocess.run(["pkill", "-x", "lasysmm-server"])
    cloud_down()
    stop("dev/fake.py", "dev/lossy.py", "live.py serve")
    if os.path.exists(SOCKET):
        os.unlink(SOCKET)


def point(x, y):
    return {"x": float(x), "y": float(y), "space": "logical"}


def do(*steps):
    for step in steps:
        verb, _, rest = step.partition(" ")
        words = rest.split()
        match verb:
            case "click":
                ask("click", point(*words[:2]) | ({"count": int(words[2])} if len(words) > 2 else {}))
            case "move":
                ask("move", point(*words))
            case "drag":
                ask("drag", {"from": point(*words[:2]), "to": point(*words[2:]), "duration_ms": 600})
            case "scroll":
                ask("scroll", point(*words[:2]) | {"dy": float(words[2])})
            case "type":
                ask("type_text", {"text": rest, "mode": "paste"})
            case "key":
                ask("key", {"keys": rest.split("+")})
            case "wait":
                time.sleep(int(rest) / 1000)
            case "shot":
                ask("screenshot", {"max_dimension": 1376, "format": "png"}, LIVE / f"shots/{rest}.png")
                print(LIVE / f"shots/{rest}.png")
            case _:
                sys.exit(f"не знаю шага «{step}»")
        time.sleep(0.15)


def sway(*command):
    sockets = Path.home().glob(".local/share/wayland-mcp/sandboxes/*/runtime/sway-ipc.*.sock")
    newest = max(sockets, key=lambda path: path.stat().st_mtime)
    subprocess.run(["swaymsg", "-s", str(newest), "--", *command], check=True)


def size(width, height):
    sway("output", "HEADLESS-1", "mode", "--custom", f"{width}x{height}")


def log():
    print(ask("app_logs", {"app_id": (LIVE / "app").read_text()}))


def call(tool, arguments="{}", path=None):
    print(ask(tool, json.loads(arguments), path))


COMMANDS = {f.__name__: f for f in (serve, up, restart, down, do, size, sway, log, call, cloud_up, cloud_down, ticks)}
if len(sys.argv) < 2 or sys.argv[1] not in COMMANDS:
    sys.exit(__doc__)
COMMANDS[sys.argv[1]](*sys.argv[2:])
