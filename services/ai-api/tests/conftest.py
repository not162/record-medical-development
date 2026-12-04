import os
import tempfile
from pathlib import Path

os.environ.setdefault("ENVIRONMENT", "development")
os.environ.setdefault("JWT_SECRET_KEY", "pytest-dev-secret-key-not-for-production-2026")
os.environ.setdefault("ADAPTIVE_UPDATE_DISABLED", "1")
_TEST_TMP_DIR = Path(tempfile.mkdtemp(prefix="rsukt_ai_api_"))
os.environ.setdefault("DATABASE_URL", f"sqlite:///{(_TEST_TMP_DIR / 'ai_api_tests.db').as_posix()}")
os.environ.setdefault("RLHF_STATE_DIR", str(_TEST_TMP_DIR / "rlhf"))
