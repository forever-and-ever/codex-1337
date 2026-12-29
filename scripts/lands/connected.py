#!/usr/bin/python3 -ISB
"""Mount isolation hides desktop files; scope abstract desktop sockets too."""

import os
import runpy

runpy.run_path("/opt/bin/headless-exec")["scope_abstract_sockets"]()
os.execl("/opt/bin/backend", "codex-land-server")
