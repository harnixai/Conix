"""Conix LIVE profiles. All files under target/tmp/live-v2 are disposable."""
import argparse
import inspect
import fcntl
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import models
import project
from snapshot import Cache, digest, inputs, write

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "target/tmp/live-v2"
TESTS = Path("crates/conix/tests")
ALIASES = dict(l0="local", l1="daily", l2="full", l3="scenario", l4="stress")
DAILY = {
    "live_cli": ["list_and_stop_work"],
    "live_demo": ["the_demo_digest_hands_each_childs"],
    "live_attach": ["a_second_client_is_refused"],
    "live_turns": ["a_turn_streams_text", "interrupt_ends_the_turn"],
    "live_flows": ["preview_is_read_only", "run_ops_release_pause", "installing_and_updating"],
    "live_jobs": ["run_now_fires_a_job", "a_firing_left_running_by_a_crash"],
    "live_plugins": ["a_plugin_from_the_package_dirs"],
    "live_tui": ["the_first_line_in_the_draft"],
    "live_tty": ["the_terminal_starts_an_instance"],
}
TWO_PROVIDERS = {"live_models", "live_xforge", "live_tty_xforge"}
SHELL = {
    "live_jobs": "a_job_with_no_network_still_runs_local_commands",
    "live_plugins": "xforge_quick_goes_from_open_to_archive_with_a_real_model",
    "live_prompts": "allow_for_the_session_is_asked_once",
    "live_tui": "ctrl_r_finds_the_permission_prompt_and_the_answer_reaches_the_instance",
    "live_turns": "a_background_task_streams_output_and_can_be_stopped a_permission_prompt_waits_for_the_answer",
    "live_xreport": "xreport_installed_from_the_library_reports_a_scripted_history_and_waits_for_the_owner",
}


class Problem(Exception):
    def __init__(self, status, reason):
        self.status, self.reason = status, reason


def native(args, timeout, extra=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith(
        ("ANTHROPIC_", "DEEPSEEK_", "CLAUDE_", "CONIX_LIVE_", "OPENAI_", "LIVE_FROM"))}
    env.update(CONIX_LIVE_ENV=str(Path.home() / ".deepseek"), LIVE_AUTO_RESUME=os.environ.get("LIVE_AUTO_RESUME","1"))
    env.update(extra or {})
    with subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          start_new_session=True, encoding="utf-8", errors="replace") as result:
        try:
            text, _ = result.communicate(timeout=timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt):
            os.killpg(result.pid, signal.SIGTERM)
            result.wait()
            raise
    if result.returncode:
        failures = re.findall(r"^test (\w+) \.\.\. FAILED", text, re.M)
        if "sandbox_apply: Operation not permitted" in text and len(failures) == 1:
            raise Problem("BLOCKED", "sandbox_apply denied " + failures[0])
        if failures:
            raise Problem("FAIL", ", ".join(failures))
        raise Problem("ERROR", "command failed: " + " ".join(args[:5]))
    count = sum(map(int, re.findall(r"test result: ok\. (\d+) passed", text)))
    if not count:
        raise Problem("ERROR", "empty selection")
    stats = {"passed": count}
    for key in ("TOKENS", "FRAMES"):
        values = re.findall("LIVE_" + key + r"=(\d+)", text)
        if values:
            stats[key.lower()] = sum(map(int, values))
    return stats


def sandbox():
    if sys.platform == "darwin" and shutil.which("sandbox-exec"):
        result = subprocess.run(["sandbox-exec", "-p", "(version 1)(allow default)(deny network*)",
                                 "/usr/bin/true"], capture_output=True, timeout=5)
        if b"sandbox_apply: Operation not permitted" in result.stderr:
            return "denied"
        return "available" if not result.returncode else "unknown"
    return "unknown"


def groups(profile, restricted):
    if profile in ("daily","full"):
        yield from DAILY.items()
    if profile == "daily":
        return
    for path in sorted(TESTS.glob("live_*.rs")):
        name = path.stem
        if profile == "scenario" and name not in {
                "live_demo", "live_tty", "live_xreport", "live_plugins", *TWO_PROVIDERS}:
            continue
        filters = []
        if name in TWO_PROVIDERS:
            yield name, None
            continue
        if name == "live_tty":
            filters = ["the_terminal_starts_an_instance"]
        if name == "live_demo":
            filters = ["--skip", "the_demo_brief"]
        if name == "live_flows":
            filters = ["--skip", "conformance", "--skip", "order_policy_change", "--skip", "independent_policy_review"]
        if restricted:
            for case in SHELL.get(name, "").split():
                filters.extend(["--skip", case])
        if profile=="full" and name in DAILY:
            if name=="live_tty" or (name=="live_plugins" and restricted):
                yield name+"-extra", []
                continue
            for case in DAILY[name]:
                filters.extend(["--skip",case])
            name += "-extra"
        yield name, filters
    if profile == "full":
        yield "conformance", ["our_session_host_passes_the_conformance_suite"]


class Run:
    def __init__(self, profile, refresh):
        self.profile = profile
        self.refresh = refresh
        self.rows = []
        self.cache = Cache(OUT / "cache", refresh)
        self.start = time.monotonic()
        self.dest = OUT / "reports" / profile
        self.base = {"os": platform.platform(), "python": platform.python_version(),
                     "runner": inputs(["scripts/live/run.py", "scripts/live/snapshot.py"])}
        self.level = sandbox()

    def emit(self, stage, status, info, elapsed=0):
        self.rows.append({"stage": stage, "status": status, "seconds": round(elapsed, 2), **info})
        print(stage, status, info.get("reason", ""), flush=True)
        data = {"profile": self.profile, "sandbox": self.level, "steps": self.rows,
                "seconds": round(time.monotonic()-self.start, 2)}
        lines = ["# Conix LIVE / " + self.profile, "", "| 阶段 | 状态 | 秒 | 明细 |",
                 "|---|---|---:|---|"]
        for row in self.rows:
            detail = {k: v for k, v in row.items() if k not in ("stage", "status", "seconds")}
            lines.append("| {stage} | {status} | {seconds} | ".format(**row)
                         + json.dumps(detail, ensure_ascii=False).replace("|", " / ") + " |")
        write(self.dest / "result.json", json.dumps(data, indent=2, ensure_ascii=False))
        write(self.dest / "result.md", "\n".join(lines) + "\n")

    def stage(self, name, deps, task):
        start = time.monotonic()
        try:
            status, data, fingerprint = self.cache.stage(name, [self.base, deps], task)
            info = {k: v for k, v in data.items() if k not in ("policy", "thread", "requirements", "files")}
            if status == "CACHED":
                info = {"snapshot": fingerprint[:12]}
            self.emit(name, status, info, time.monotonic()-start)
            return data, fingerprint
        except Problem as e:
            self.emit(name, e.status, {"reason": e.reason}, time.monotonic()-start)
        except (ValueError, OSError, subprocess.TimeoutExpired, RuntimeError) as e:
            self.emit(name, "FAIL" if isinstance(e, ValueError) else "ERROR",
                      {"reason": type(e).__name__}, time.monotonic()-start)
        return None, None

    def fixture(self, root, gpt, size):
        root.mkdir()
        # Recreate trusted code deterministically, never run source from an editable cache.
        stats = project.generate(root, size)
        source = inputs(["scripts/live/fixture/orders.py"] +
                        (["scripts/live/fixture/api.py"] if size == "B" else []))
        files = {p.name:p.read_text() for p in root.iterdir()}
        _, seed = self.stage(size+"-generate", [source, size, digest(files)],
                             lambda: {**stats, "files":files})
        if not seed:
            return
        requirements = (root / "README.md").read_text() + (root / "policy.json").read_text()
        plan, planned = self.stage(size+"-plan", [seed, self.reviewer, requirements],
            lambda: gpt.plan(requirements) if gpt else
            {"requirements": requirements, "reviewer": "native Flash + assertions"})
        if not planned:
            return

        def change():
            result = native(["scripts/live.sh", "live_flows", "order_policy_change_and_session_recall",
                             "--exact", "--nocapture"], 240, {"CONIX_LIVE_FIXTURE": str(root)})
            policy = json.loads((root / "policy.json").read_text())
            if digest(policy) != digest(project.EXPECTED):
                raise ValueError("unexpected policy")
            return {**result, "policy": policy}

        changed, key = self.stage(size+"-change", [planned, self.runtime, self.test_inputs("live_flows")], change)
        if not key:
            return
        (root / "policy.json").write_text(json.dumps(changed["policy"]))
        _, verified = self.stage(size+"-accept", [key, digest(inspect.getsource(project.verify)), project.FULL_ACCEPTANCE if size=="B" else "stock"],
                                 lambda: project.verify(root, size))
        if not verified:
            return
        def review():
            if gpt:
                return gpt.review(plan, changed["policy"])
            return native(["scripts/live.sh", "live_flows", "independent_policy_review", "--exact",
                           "--nocapture"], 180, {"CONIX_LIVE_FIXTURE": str(root)})
        _, reviewed = self.stage(size+"-review", [verified, self.reviewer], review)
        if reviewed:
            self.stage(size+"-archive", [reviewed], lambda: {"accepted": True,
                       "policy": changed["policy"], "source": source, **stats,
                       "files":{p.name:p.read_text() for p in root.iterdir()}})

    def test_inputs(self, group):
        files = [TESTS / (group+".rs"), TESTS / "live", "scripts/live.sh"]
        if group in ("live_flows","live_plugins","live_xforge","live_xreport","live_demo","live_tty","live_tty_xforge"):
            files.extend(["examples", "plugins", "crates/flow/packs", "crates/flow/flows"])
        return inputs(files)

    def execute(self, directory):
        if self.refresh:
            os.environ["LIVE_AUTO_RESUME"]="0"
        if self.profile == "stress":
            seconds = int(os.environ.get("LIVE_PRESSURE_SECONDS", "1800"))
            if not 1 <= seconds <= 86400:
                raise ValueError("LIVE_PRESSURE_SECONDS must be 1..86400")
            self.cache.refresh = True
            self.stage("pressure", seconds, lambda: native(["cargo", "test", "-p", "host",
                       "--test", "live_pressure", "--", "--ignored", "--nocapture"], seconds+600))
            return
        if self.profile == "local":
            self.cache.refresh = True
            self.stage("local", [], lambda: native(["scripts/live.sh", "local"], 900))
            return
        for program in ("git", "cargo"):
            if not shutil.which(program):
                self.emit(program, "ERROR", {"reason": "not installed"})
                return
        try:
            flash = models.flash_config(Path.home() / ".deepseek")
        except (ValueError, OSError):
            self.emit("Flash", "BLOCKED", {"reason": "check ~/.deepseek, Flash only"})
            return
        self.emit("Flash-config", "PASS", flash)
        gpt = models.Codex(directory)
        try:
            gpt.probe()
            self.emit("GPT-resume", "PASS", {"model": models.GPT, "tokens": gpt.tokens})
        except (OSError, subprocess.TimeoutExpired, ValueError, RuntimeError, KeyError) as e:
            self.emit("GPT-resume", "BLOCKED", {"reason": str(e) if isinstance(e, RuntimeError)
                      else type(e).__name__, "fallback": models.FLASH})
            gpt = None
        if self.profile == "doctor":
            self.emit("command-sandbox", {"denied":"BLOCKED","available":"PASS"}.get(self.level,"SKIP"),
                      {"capability":self.level})
            self.cache.refresh = True
            self.stage("Flash-roundtrip", [], lambda: native(["scripts/live.sh","live_turns",
                       "a_turn_streams_text_and_ends_with_usage"], 240))
            return
        src = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "agix/crates",
               "agix/Cargo.toml", *Path("crates").glob("*/src"), *Path("crates").glob("*/Cargo.toml"),
               *Path("crates").glob("*/build.rs"), "crates/i18n/locales"]
        self.runtime = [inputs(src), flash, self.level, subprocess.check_output(["rustc","-V"],text=True).strip()]
        self.reviewer = [models.GPT if gpt else models.FLASH, inputs(["scripts/live/models.py"])]
        if self.profile != "scenario":
            self.fixture(directory / "project", gpt, "B" if self.profile=="full" else "A")
        bundle_tests=["xforge","xforge_lines","xreport"]
        args=["cargo","test","-p","harnix-flow"]
        for suite in bundle_tests:
            args.extend(["--test",suite])
        args.extend(["--","each_path_dry_runs","a_solid_run_forks","a_major_run_has","a_run_goes_collect"])
        self.stage("bundle-offline", [self.runtime, inputs(["crates/flow/tests", "crates/flow/packs",
                   "crates/flow/examples", "crates/flow/flows", "examples"]),args],
                   lambda: native(args,600))
        for name, filters in groups(self.profile, self.level == "denied"):
            if filters is None:
                self.emit(name, "SKIP", {"reason": "separate Claude endpoint required"})
                continue
            group = "live_flows" if name == "conformance" else name.removesuffix("-extra")
            extra = name.endswith("-extra") or self.profile=="scenario" or name not in DAILY
            if self.level == "denied" and extra:
                for case in SHELL.get(group, "").split():
                    self.emit(case, "BLOCKED", {"reason": "nested sandbox denied"})
            if extra and group in ("live_tty","live_demo"):
                self.emit(group+"-Claude", "SKIP", {"reason": "separate Claude endpoint required",
                          "cases": 3 if group=="live_tty" else 1})
            if name.endswith("-extra") and not filters:
                continue
            cmd = ["scripts/live.sh", group, *filters]
            self.stage(name, [self.runtime, self.test_inputs(group), cmd],
                       lambda: native(cmd, 600 if self.profile=="daily" else 1800))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("profile", choices=[*ALIASES, *ALIASES.values(), "doctor", "report"])
    parser.add_argument("--refresh", action="store_true")
    args = parser.parse_args()
    os.chdir(ROOT)
    if args.profile=="report":
        for report in sorted((OUT/"reports").glob("*/result.md")):
            print(report.read_text())
        return 0
    os.umask(0o077)
    OUT.mkdir(parents=True, exist_ok=True)
    with (OUT / "runner.lock").open("a") as lock, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(lock, fcntl.LOCK_EX)
        run = Run(ALIASES.get(args.profile, args.profile), args.refresh)
        run.execute(Path(tmp))
        print(run.dest / "result.md")
        return int(any(r["status"] in ("FAIL", "ERROR") or
                       (r["status"] == "BLOCKED" and (r["stage"] != "GPT-resume"
                        or run.profile == "doctor")) for r in run.rows))


if __name__ == "__main__":
    sys.exit(main())
