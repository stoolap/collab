# nativecontext.py PORTFILE: tokens.py's fake Responses service
import os
import runpy

runpy.run_path(os.path.join(os.path.dirname(os.path.abspath(__file__)), "tokens.py"), run_name="__main__")
