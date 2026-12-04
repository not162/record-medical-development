import os
import sys
import tempfile
from pathlib import Path

# Isolasi environment tes SEBELUM mengimpor modul app.* agar tidak menyentuh DB produksi
# dan tidak memicu RuntimeWarning JWT_SECRET_KEY / ENVIRONMENT=production.
_TEST_TMP_DIR = Path(tempfile.mkdtemp(prefix="rsukt_root_tests_"))
_TEST_DB_PATH = _TEST_TMP_DIR / "clinical_agent_test.db"
os.environ["DATABASE_URL"] = f"sqlite:///{_TEST_DB_PATH.as_posix()}"
os.environ["ENVIRONMENT"] = "development"
os.environ["JWT_SECRET_KEY"] = "pytest-isolated-jwt-secret-key-not-for-production-2026"
os.environ["ADMIN_BOOTSTRAP_PASSWORD"] = "password"
os.environ["ADAPTIVE_UPDATE_DISABLED"] = "1"
os.environ["RLHF_STATE_DIR"] = str(_TEST_TMP_DIR / "rlhf_state")

# Add services/ai-api to sys.path so app modules are directly importable in all tests
api_root = Path(__file__).resolve().parent.parent / "services" / "ai-api"
if str(api_root) not in sys.path:
    sys.path.insert(0, str(api_root))

import pytest  # noqa: E402
from app.config import settings  # noqa: E402

settings.DATABASE_PATH = _TEST_DB_PATH

from app.database import Base, engine  # noqa: E402
from app.main import ensure_default_admin  # noqa: E402
from app.ml import cardio_classifier, text_classifier  # noqa: E402
from app.ml.export_service import ResearchExportService  # noqa: E402
from app.ml.noise_stress_tester import NoiseStressTester  # noqa: E402
from app.rag.hybrid_search import hybrid_rag_engine  # noqa: E402
from app.routes import admin as admin_routes  # noqa: E402
from app.security import rate_limit, tiers  # noqa: E402

# Isolasi direktori artefak/model tes agar tidak menimpa model/dataset repo
cardio_classifier.MODELS_DIR = _TEST_TMP_DIR / "models" / "cardio_risk"
cardio_classifier.MODELS_DIR.mkdir(parents=True, exist_ok=True)
text_classifier.MODELS_DIR = _TEST_TMP_DIR / "models" / "text_classifier"
text_classifier.MODELS_DIR.mkdir(parents=True, exist_ok=True)
ResearchExportService.EXPORT_DIR = str(_TEST_TMP_DIR / "exports")
ResearchExportService.FIGURES_DIR = str(_TEST_TMP_DIR / "exports" / "figures")
NoiseStressTester.DEFAULT_EXPERIMENTS_DIR = str(_TEST_TMP_DIR / "noise_experiments")
admin_routes.PREFERENCES_EXPORT_DIR = _TEST_TMP_DIR / "preferences"

hybrid_rag_engine.db_path = _TEST_DB_PATH.as_posix()
Base.metadata.create_all(bind=engine)
ensure_default_admin()


@pytest.fixture(autouse=True)
def _reset_rate_limiters():
    """Reset in-memory rate limiters between tests so repeated logins/chats don't hit 429."""
    rate_limit.login_limiter._hits.clear()
    rate_limit.recovery_limiter._hits.clear()
    tiers._rate_limits.clear()
    yield
