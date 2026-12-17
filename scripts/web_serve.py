"""Serves the web build on this machine and sends its /github/ requests on to the GitHub API
with the token of `gh`, so the page never holds the token.

Usage: python3 scripts/web_serve.py <folder> <port>
"""

import functools
import http.server
import os
import subprocess
import sys
import urllib.error
import urllib.request

API = "https://api.github.com/"
PREFIX = "/github/"
SIGN_IN = b'{"message": "No GitHub token: run `gh auth login`, or set GITHUB_TOKEN"}'


def allowed(headers, port):
    """Only the page itself may use the token. The host must name this machine, so that a
    site whose name points here cannot reach it, and the request must come from the same
    origin with the page's own header, which another site cannot send without a preflight
    this server never grants."""
    host = headers.get("Host", "")
    return (
        host in (f"localhost:{port}", f"127.0.0.1:{port}")
        and headers.get("Origin", f"http://{host}") == f"http://{host}"
        and headers.get("Sec-Fetch-Site", "same-origin") == "same-origin"
        and headers.get("X-Catnip") == "1"
    )


def find_token():
    token = os.environ.get("GITHUB_TOKEN", "").strip()
    if token:
        return token
    try:
        done = subprocess.run(["gh", "auth", "token"], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return ""
    return done.stdout.strip() if done.returncode == 0 else ""


class Handler(http.server.SimpleHTTPRequestHandler):
    token = ""

    def do_GET(self):
        if self.path.startswith(PREFIX):
            return self.forward()
        super().do_GET()

    def do_POST(self):
        if self.path.startswith(PREFIX):
            return self.forward()
        self.send_error(405)

    def forward(self):
        if not allowed(self.headers, self.server.server_address[1]):
            return self.send_error(403)
        Handler.token = Handler.token or find_token()
        if not Handler.token:
            return self.answer(401, "application/json", SIGN_IN)
        body = None
        if self.command == "POST":
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        req = urllib.request.Request(API + self.path[len(PREFIX):], data=body, method=self.command)
        req.add_header("Authorization", f"Bearer {Handler.token}")
        req.add_header("Accept", self.headers.get("Accept", "application/json"))
        req.add_header("User-Agent", "catnip")
        if body is not None:
            req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                status, kind, data = r.status, r.headers.get("Content-Type", ""), r.read()
        except urllib.error.HTTPError as e:
            status, kind, data = e.code, e.headers.get("Content-Type", ""), e.read()
        except urllib.error.URLError:
            return self.send_error(502, "Can't reach GitHub")
        if status == 401:
            # gh may have signed in again since the token was read.
            Handler.token = ""
        self.answer(status, kind, data)

    def answer(self, status, kind, data):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    folder, port = sys.argv[1], int(sys.argv[2])
    handler = functools.partial(Handler, directory=folder)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    print(f"Serving http://localhost:{port}")
    server.serve_forever()


if __name__ == "__main__":
    main()
