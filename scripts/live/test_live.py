import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

import models
import project
import run
from snapshot import Cache, inputs


class LiveTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_flash_only_and_no_execution(self):
        path = self.root / "settings"
        config = ("export ANTHROPIC_BASE_URL=https://api.deepseek.com/anthropic\n"
                  "ANTHROPIC_MODEL=deepseek-flash\nANTHROPIC_AUTH_TOKEN=test-only\n")
        path.write_text(config)
        self.assertNotIn("test-only", json.dumps(models.flash_config(path)))
        for invalid in [config.replace("flash", "other"),
                        config + "ANTHROPIC_SMALL_FAST_MODEL=other\n",
                        config.replace("api.deepseek.com", "invalid.example")]:
            path.write_text(invalid)
            with self.assertRaises(ValueError):
                models.flash_config(path)

    def test_explicit_thread_only(self):
        session = str(uuid.uuid4())
        codex = models.Codex(self.root)

        def result(thread, message):
            events = [{"type":"thread.started","thread_id":thread},
                      {"type":"item.completed","item":{"type":"agent_message","text":message}}]
            return subprocess.CompletedProcess([], 0, "\n".join(map(json.dumps,events)))

        with patch("models.secrets.token_hex", return_value="ticket"), patch(
                "models.subprocess.run", side_effect=[result(session, "READY"), result(session, "ticket"),
                                                     result(str(uuid.uuid4()), "PASS")]) as cli:
            codex.probe()
            cmd = cli.call_args.args[0]
            self.assertEqual(cmd[-3:], ["resume",session,"-"])
            self.assertNotIn("--ephemeral", cmd)
            self.assertNotIn("--last", cmd)
            self.assertNotIn("ANTHROPIC_AUTH_TOKEN", cli.call_args.kwargs["env"])
            with self.assertRaises(RuntimeError):
                codex.turn("review")

    def test_damage_failure_and_refresh(self):
        cache = Cache(self.root)
        calls = []
        def action():
            calls.append(1)
            return {"done": True}
        self.assertEqual(cache.stage("step", 1, action)[0], "PASS")
        self.assertEqual(cache.stage("step", 1, action)[0], "CACHED")
        next(self.root.rglob("*.json")).write_text("{}")
        self.assertEqual(cache.stage("step", 1, action)[0], "PASS")
        with self.assertRaises(ValueError):
            Cache(self.root, True).stage("step", 1, lambda: int("invalid"))
        self.assertEqual(cache.stage("step", 1, action)[0], "PASS")
        self.assertEqual(len(calls), 3)

    def test_only_affected_stages_repeat(self):
        cache = Cache(self.root / "cache")
        src = self.root / "config"
        def pipeline(review_version):
            gen, _, key = cache.stage("generate", inputs([src]), dict)
            change, _, output = cache.stage("change", key, dict)
            review, _, _ = cache.stage("review", [output, review_version], dict)
            return gen,change,review
        src.write_text("one")
        self.assertEqual(pipeline(1), ("PASS",)*3)
        self.assertEqual(pipeline(2), ("CACHED","CACHED","PASS"))
        src.write_text("two")
        self.assertEqual(pipeline(2), ("PASS",)*3)

    def test_both_sizes_and_unchanged_sources(self):
        for size, target in (("A",1000),("B",6000)):
            root = self.root / size
            root.mkdir()
            stats = project.generate(root, size)
            self.assertLess(abs(stats["loc"] - target), target / 5)
            with self.assertRaises(ValueError):
                project.verify(root,size)
            (root/"policy.json").write_text(json.dumps(project.EXPECTED))
            project.verify(root,size)
            (root/"orders.py").write_text("raise RuntimeError")
            with self.assertRaisesRegex(ValueError,"source mismatch"):
                project.verify(root,size)

    def test_unsupported_groups_not_counted_as_passing(self):
        full = dict(run.groups("full", True))
        self.assertIsNone(full["live_models"])
        self.assertIn("a_job_with_no_network_still_runs_local_commands", full["live_jobs-extra"])
        self.assertNotIn("live_xforge", dict(run.groups("daily", False)))

    def test_cli_resumes_with_summary_when_snapshot_is_from_another_thread(self):
        codex = models.Codex(self.root)
        codex.thread = str(uuid.uuid4())
        old = {"thread": str(uuid.uuid4()), "requirements": "only restore once"}
        with patch.object(codex, "turn", return_value="PASS") as turn:
            got = codex.review(old, project.EXPECTED)
            self.assertTrue(got["restored"])
            self.assertIn(old["requirements"], turn.call_args.args[0])
            self.assertNotIn(old["thread"], turn.call_args.args[0])
        with patch.object(codex, "turn", return_value="REJECT"):
            with self.assertRaises(ValueError):
                codex.review(old, project.EXPECTED)

    def test_full_supplements_daily_without_repeating_shared_cases(self):
        full = dict(run.groups("full", False))
        for name, cases in run.DAILY.items():
            self.assertEqual(full[name], cases)
            if name != "live_tty":
                for case in cases:
                    self.assertIn(case, full[name + "-extra"])

    def test_native_does_not_count_an_empty_or_blocked_selection(self):
        import sys
        for code, expected in [
            ("print('test result: ok. 0 passed')", "ERROR"),
            ("print('test case ... FAILED'); exit(1)", "FAIL"),
            ("print('test case ... FAILED\\nsandbox_apply: Operation not permitted'); exit(1)", "BLOCKED"),
        ]:
            with self.assertRaises(run.Problem) as error:
                run.native([sys.executable, "-c", code], 10)
            self.assertEqual(error.exception.status, expected)
