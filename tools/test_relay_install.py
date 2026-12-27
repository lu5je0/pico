"""Compatibility entry point for scripts and unittest discovery."""
from pathlib import Path
from runpy import run_path
import unittest

suite = Path(__file__).resolve().parents[1] / "server/tests/test_relay_installation.py"
RelayInstall = run_path(str(suite), run_name="server.tests.test_relay_installation")["RelayInstall"]

if __name__ == "__main__":
    unittest.main()
