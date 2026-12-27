"""Compatibility entry point for scripts and unittest discovery."""
from pathlib import Path
from runpy import run_path
import unittest

suite = Path(__file__).resolve().parents[1] / "server/tests/test_relay_sessions.py"
RelayTests = run_path(str(suite), run_name="server.tests.test_relay_sessions")["RelayTests"]

if __name__ == "__main__":
    unittest.main(verbosity=2)
