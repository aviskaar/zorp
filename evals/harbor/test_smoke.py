#!/usr/bin/env python3
"""Checks for the Harbor adapter in zorp_agent.py.

These run against the real Harbor SDK on purpose. The version of this file
that stubbed the SDK out passed for a year while the adapter it tested could
not be imported, because the stub described an interface Harbor never had.

    pip install harbor
    python -m unittest discover -s evals/harbor -t .
"""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
import asyncio
from unittest.mock import AsyncMock, MagicMock, patch

# Skip only when Harbor itself is absent. An adapter that fails to import
# against an installed Harbor is a drifted interface, which is the one
# thing these tests exist to catch, so that import is deliberately not
# guarded: it must fail, not skip. Harbor 0.18 had no
# `harbor.agents.model_connection`, and a guarded import read that as
# seven passes.
try:
    import harbor  # noqa: F401

    HARBOR_MISSING = ""
except ImportError as exc:  # pragma: no cover - depends on the environment
    HARBOR_MISSING = str(exc)

if not HARBOR_MISSING:
    from evals.harbor.zorp_agent import ZorpAgent


@unittest.skipIf(HARBOR_MISSING, f"harbor not installed: {HARBOR_MISSING}")
class TestZorpAgentAdapter(unittest.TestCase):
    def agent(self, model: str | None = None) -> ZorpAgent:
        # Instantiating at all is the point: BaseInstalledAgent is abstract,
        # so this fails if the adapter misses or misspells a method.
        return ZorpAgent(logs_dir=Path("/tmp"), model_name=model)

    def test_name(self):
        self.assertEqual(ZorpAgent.name(), "zorp-agent")

    def test_import_path_is_the_one_the_docs_use(self):
        self.assertEqual(
            ZorpAgent.import_path(), "evals.harbor.zorp_agent:ZorpAgent"
        )

    def test_anthropic_model_selects_the_anthropic_wire_format(self):
        with patch.dict(os.environ, {"ANTHROPIC_API_KEY": "test-key"}, clear=False):
            env = self.agent("anthropic/claude-opus-5")._zorp_env()
        self.assertEqual(env["ZORP_MODEL"], "claude-opus-5")
        self.assertEqual(env["ZORP_PROVIDER"], "anthropic")
        self.assertEqual(env["ZORP_API_KEY"], "test-key")

    def test_openai_compatible_model_leaves_the_provider_alone(self):
        overrides = {"OPENAI_BASE_URL": "http://host.docker.internal:11434/v1"}
        with patch.dict(os.environ, overrides, clear=False):
            env = self.agent("openai/gemma4:e4b")._zorp_env()
        self.assertEqual(env["ZORP_MODEL"], "gemma4:e4b")
        self.assertEqual(env["ZORP_BASE_URL"], overrides["OPENAI_BASE_URL"])
        self.assertNotIn("ZORP_PROVIDER", env)

    def test_a_keyless_local_endpoint_sends_no_key(self):
        with patch.dict(os.environ, {}, clear=True):
            env = self.agent("openai/gemma4:e4b")._zorp_env()
        self.assertNotIn("ZORP_API_KEY", env)

    def test_the_agent_runs_from_the_filesystem_root(self):
        # The path policy's root is the working directory, and a task may
        # write anywhere in its disposable container.
        agent = self.agent("openai/gemma4:e4b")
        agent.exec_as_agent = AsyncMock()
        asyncio.run(agent.run("do the task", MagicMock(), MagicMock()))
        self.assertEqual(agent.exec_as_agent.call_args.kwargs["cwd"], "/")

    def test_the_instruction_names_the_tasks_workdir(self):
        # Running from `/` put a task's relative `hello.txt` at `/hello.txt`
        # while its tests read `/app/hello.txt`.
        agent = self.agent("openai/m")
        agent.exec_as_agent = AsyncMock(return_value=MagicMock(stdout="/app\n"))
        asyncio.run(agent.run("create hello.txt", MagicMock(), MagicMock()))
        command = agent.exec_as_agent.call_args.kwargs["command"]
        self.assertIn("working directory is /app", command)
        self.assertIn("create hello.txt", command)

    def test_a_root_workdir_leaves_the_instruction_alone(self):
        agent = self.agent("openai/m")
        agent.exec_as_agent = AsyncMock(return_value=MagicMock(stdout="/\n"))
        asyncio.run(agent.run("create hello.txt", MagicMock(), MagicMock()))
        command = agent.exec_as_agent.call_args.kwargs["command"]
        self.assertNotIn("working directory", command)

    def _trial(self, tmp: Path, task_toml: str, config: dict) -> MagicMock:
        """A fake environment laid out the way Harbor lays out a trial."""
        (tmp / "task" / "environment").mkdir(parents=True)
        (tmp / "task" / "task.toml").write_text(task_toml)
        (tmp / "config.json").write_text(json.dumps(config))
        env = MagicMock()
        env.environment_dir = tmp / "task" / "environment"
        env.trial_paths.config_path = tmp / "config.json"
        return env

    def _env_for_run(self, environment) -> dict:
        agent = self.agent("openai/m")
        agent.exec_as_agent = AsyncMock(return_value=MagicMock(stdout="/app\n"))
        asyncio.run(agent.run("do it", environment, MagicMock()))
        return agent.exec_as_agent.call_args.kwargs["env"]

    def test_the_task_time_limit_becomes_the_deadline(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self._env_for_run(
                self._trial(Path(tmp), "[agent]\ntimeout_sec = 900.0\n", {"agent": {}})
            )
        self.assertIn(int(env["ZORP_DEADLINE_SECS"]), (869, 870))

    def test_the_trial_override_cap_and_multiplier_apply(self):
        config = {
            "agent": {"override_timeout_sec": 3600, "max_timeout_sec": 1800},
            "timeout_multiplier": 2.0,
        }
        with tempfile.TemporaryDirectory() as tmp:
            env = self._env_for_run(
                self._trial(Path(tmp), "[agent]\ntimeout_sec = 900.0\n", config)
            )
        self.assertIn(int(env["ZORP_DEADLINE_SECS"]), (3569, 3570))

    def test_no_readable_limit_sets_no_deadline(self):
        self.assertNotIn("ZORP_DEADLINE_SECS", self._env_for_run(MagicMock()))
        with tempfile.TemporaryDirectory() as tmp:
            env = self._env_for_run(self._trial(Path(tmp), "", {}))
        self.assertNotIn("ZORP_DEADLINE_SECS", env)

    def test_the_session_store_is_kept_with_the_trial_logs(self):
        # The trace, reasoning included, lives in sessions.db. In the
        # container it dies with the trial; in the logs dir Harbor keeps it.
        agent = self.agent("openai/m")
        self.assertEqual(
            agent._zorp_env()["ZORP_STATE_DB"],
            f"{agent.environment_logs_dir}/sessions.db",
        )

    def test_binary_path_follows_the_container_architecture(self):
        with patch.dict(os.environ, {}, clear=True):
            path = self.agent()._host_binary("amd64")
        self.assertEqual(path.parts[-3:], ("harbor", "amd64", "zorp-agent"))

    def test_zorp_agent_bin_overrides_the_built_path(self):
        with patch.dict(os.environ, {"ZORP_AGENT_BIN": "/opt/zorp-agent"}):
            path = self.agent()._host_binary("amd64")
        self.assertEqual(path, Path("/opt/zorp-agent"))

    def test_without_a_roster_the_command_is_the_plain_run(self):
        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop("ZORP_ENSEMBLE", None)
            agent = self.agent("openai/m")
            command = agent._command("do it", "/logs/zorp-agent.txt")
            env = agent._zorp_env()
        self.assertTrue(command.startswith("/installed-agent/zorp-agent --yes "))
        self.assertNotIn(" ensemble ", command)
        self.assertNotIn("ZORP_ENSEMBLE", env)

    def test_a_roster_on_the_host_switches_to_the_ensemble_subcommand(self):
        with patch.dict(os.environ, {"ZORP_ENSEMBLE": "/host/roster.toml"}, clear=False):
            agent = self.agent("openai/m")
            command = agent._command("do it", "/logs/zorp-agent.txt")
            env = agent._zorp_env()
        self.assertTrue(
            command.startswith("/installed-agent/zorp-agent ensemble --yes "), command
        )
        self.assertIn("| stdbuf -oL tee /logs/zorp-agent.txt", command)
        self.assertEqual(env["ZORP_ENSEMBLE"], "/installed-agent/ensemble.toml")
        self.assertEqual(env["ZORP_ENSEMBLE_LOG_DIR"], str(agent.environment_logs_dir))


if __name__ == "__main__":
    unittest.main(verbosity=2)
