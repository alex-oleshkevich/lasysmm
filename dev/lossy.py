#!/usr/bin/env python3
"""Прокси 127.0.0.1:8091 к серверу публикации, который теряет ответы.

target/live/lose — потерять один ответ на PUT, target/live/hold — держать ответы на PUT 12 секунд.
"""
import http.client
import socket
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LIVE = Path(__file__).resolve().parent.parent / "target/live"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def body(self):
        if self.headers.get("Transfer-Encoding") != "chunked":
            return self.rfile.read(int(self.headers.get("Content-Length") or 0))
        body = b""
        while size := int(self.rfile.readline().strip(), 16):
            body += self.rfile.read(size)
            self.rfile.readline()
        self.rfile.readline()
        return body

    def forward(self):
        server = http.client.HTTPConnection("127.0.0.1", 8090)
        skipped = ("host", "transfer-encoding", "content-length")
        server.request(self.command, self.path, self.body(),
                       {k: v for k, v in self.headers.items() if k.lower() not in skipped})
        answer = server.getresponse()
        data = answer.read()
        print(self.command, self.path, answer.status, flush=True)
        if self.command == "PUT" and (LIVE / "hold").exists():
            time.sleep(12)
        if self.command == "PUT" and (LIVE / "lose").exists():
            (LIVE / "lose").unlink()
            print("ответ потерян", flush=True)
            self.close_connection = True
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        self.send_response(answer.status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = forward


ThreadingHTTPServer(("127.0.0.1", 8091), Handler).serve_forever()
