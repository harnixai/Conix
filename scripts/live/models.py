"""Only the native Conix harness reads Flash credentials. Codex receives no provider keys."""
import json
import os
import secrets
import subprocess
import uuid
from pathlib import Path

GPT = "gpt-6.3-astra"
FLASH = "deepseek-flash"


def flash_config(path):
    fields = {}
    for line in path.read_text().splitlines():
        key, sep, value = line.strip().removeprefix("export ").partition("=")
        if sep and key.strip().startswith("ANTHROPIC_"):
            fields[key.strip()] = value.strip().strip("\"'")
    if (not fields.get("ANTHROPIC_AUTH_TOKEN") or
            fields.get("ANTHROPIC_BASE_URL", "").rstrip("/") != "https://api.deepseek.com/anthropic" or
            fields.get("ANTHROPIC_MODEL") != FLASH or
            any(v != FLASH for k, v in fields.items() if k.endswith("_MODEL"))):
        raise ValueError("Expected the DeepSeek Anthropic endpoint and Flash only")
    return {"endpoint": "api.deepseek.com/anthropic", "model": FLASH}


class Codex:
    """One explicit thread per active project. A new process rehydrates from validated artifacts."""
    def __init__(self, cwd):
        self.cwd = cwd
        self.thread = None
        self.tokens = 0

    def turn(self, prompt):
        args = ["codex", "exec", "--sandbox", "read-only", "--no-subagents",
                "--no-read-memories", "--ignore-user-config", "--skip-git-repo-check",
                "--json", "--model", GPT]
        if self.thread:
            args.extend(["resume", self.thread])
        env = {k: v for k, v in os.environ.items() if k in (
            "HOME", "USER", "PATH", "TMPDIR", "CODEX_HOME", "LANG", "SSL_CERT_FILE")}
        result = subprocess.run([*args, "-"], cwd=self.cwd, env=env, text=True,
                                input="Use no tools. " + prompt, capture_output=True, timeout=35)
        if result.returncode:
            reason = "permission denied" if "Operation not permitted" in result.stderr else "CLI error"
            raise RuntimeError(reason)
        reply, active = "", None
        for line in result.stdout.splitlines():
            event = json.loads(line)
            if event["type"] == "thread.started":
                active = str(uuid.UUID(event["thread_id"]))
            if event["type"] == "item.completed" and event["item"]["type"] == "agent_message":
                reply = event["item"]["text"].strip()
            if event["type"] == "turn.completed":
                usage = event.get("usage") or {}
                self.tokens += usage.get("input_tokens", 0) + usage.get("output_tokens", 0)
        if not active or (self.thread and active != self.thread) or not reply:
            raise RuntimeError("missing reply or thread mismatch")
        self.thread = active
        return reply

    def probe(self):
        ticket = secrets.token_hex(8)
        if self.turn(f"Remember ticket {ticket}. Reply only READY.") != "READY":
            raise RuntimeError("handshake failed")
        if self.turn("Reply only with the ticket I gave you.") != ticket:
            raise RuntimeError("context not retained")

    def plan(self, summary):
        answer = self.turn(f"Remember this requirement: {summary}. Which two policy flags must "
                           "be true? Reply only with their names separated by a comma.")
        if {s.strip() for s in answer.split(",")} != {"idempotent", "restore_stock"}:
            raise ValueError("plan did not cover both requirements")
        return {"thread": self.thread, "requirements": summary}

    def review(self, plan, policy):
        context = "" if plan["thread"] == self.thread else "Restored plan: " + plan["requirements"]
        answer = self.turn(f"{context} Review this policy against the previous requirements: "
                           f"{json.dumps(policy)}. Reply only PASS or REJECT.")
        if answer != "PASS":
            raise ValueError("GPT review did not pass")
        return {"thread": self.thread, "review": answer, "restored": self.thread != plan["thread"]}
