"""Drive a real Codex MCP client against the ephemeral community test only."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import shutil
from contextlib import contextmanager
import time
import threading


def verify(process):
    serial = 0

    def call(method, params):
        nonlocal serial
        serial += 1
        msg = dict(method=method, params=params, id=serial)
        process.stdin.write(json.dumps(msg) + "\n")
        process.stdin.flush()
        for line in process.stdout:
            item = json.loads(line)
            if item.get("id") == serial:
                if "error" in item:
                    raise RuntimeError(method, item["error"].get("message", "")[:240])
                return item["result"]
        raise RuntimeError("Codex connection terminated")

    info = call("initialize", {"clientInfo": {"name": "pigeonchat_test",
                "title": "PigeonChat test", "version": "1.0.0"},
                "capabilities": {"experimentalApi": True}})
    print("Client:", info.get("userAgent", "").split(" ")[0], file=sys.stderr)
    process.stdin.write('{"method":"initialized"}\n')
    process.stdin.flush()
    thread = call("thread/start", {"ephemeral": True, "sandbox": "read-only",
                  "approvalPolicy": "never"})["thread"]["id"]
    for _ in range(30):
        status = call("mcpServerStatus/list", {"threadId": thread})
        servers = [s for s in status["data"] if s["name"] == "pigeonchat"]
        if servers and "reply_message" in servers[0]["tools"]:
            break
        time.sleep(.3)
    else:
        raise RuntimeError("Codex could not find authorized tools")
    tools = servers[0]["tools"]
    assert "send_message" not in tools
    print("Codex tool inventory", len(tools), file=sys.stderr)

    def tool(name, **args):
        result = call("mcpServer/tool/call", {"threadId": thread,
                      "server": "pigeonchat", "tool": name, "arguments": args})
        assert not result.get("isError"), name
        return json.loads(result["content"][0]["text"])

    channel = int(sys.argv[2])
    assert tool("get_self")["bot"]["bot"]
    tool("subscribe_events", channels=[channel], events=["message.mentioned"])
    print("READY", flush=True)
    events = tool("wait_for_events", timeout_ms=8000)["events"]
    assert events and events[0]["text"] == "@helper codex-check"
    sent = tool("reply_message", channel_id=channel,
                message_id=events[0]["message_id"], text="Codex MCP verified")
    assert sent["message_id"]
    print("Codex MCP event and reply OK", file=sys.stderr)


@contextmanager
def isolated_home():
    directory = tempfile.mkdtemp(prefix="pigeon-codex-")
    try:
        yield directory
    finally:
        # A child logger on Windows may still be releasing its directory.
        for _ in range(40):
            try:
                shutil.rmtree(directory)
                break
            except PermissionError:
                time.sleep(.25)
        else:
            print("Temporary directory cleanup deferred (in use)", file=sys.stderr)


with isolated_home() as directory:
    home = Path(directory)
    port = int(sys.argv[1])
    (home / "config.toml").write_text(
        '[mcp_servers.pigeonchat]\n'
        f'url = "http://127.0.0.1:{port}/mcp"\n'
        'bearer_token_env_var = "PIGEONCHAT_MCP_TOKEN"\n', encoding="utf8")
    proc = subprocess.Popen(["codex", "app-server", "--listen", "stdio://"],
        env=dict(os.environ, CODEX_HOME=directory, NO_PROXY="127.0.0.1,localhost"),
        cwd=home.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True, encoding="utf8")
    timer = threading.Timer(50, proc.kill)
    timer.start()
    try:
        verify(proc)
    finally:
        timer.cancel()
        proc.stdin.close()
        try:
            proc.wait(4)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
