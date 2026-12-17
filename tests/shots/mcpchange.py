"""Serve changed definitions with the approval for the old definition."""
import os, runpy, sys

sys.argv.append("--changed")
runpy.run_path(os.path.join(os.path.dirname(os.path.abspath(__file__)), "mcpcard.py"), run_name="__main__")
