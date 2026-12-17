import os
import tempfile

# 테스트가 사용자의 다운로드 캐시(%LOCALAPPDATA%\sneakernet\cache)를 읽거나 채우지 않도록 프로세스마다 빈 캐시를 쓴다.
os.environ["SNEAKERNET_CACHE_DIR"] = tempfile.mkdtemp(prefix="snk-cache-test-")
import atexit, shutil
atexit.register(shutil.rmtree, os.environ["SNEAKERNET_CACHE_DIR"], True)
