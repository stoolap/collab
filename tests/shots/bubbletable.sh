# A short answer and a wide five-column Markdown table in one conversation.
# The three-column table is in bubbles.sh.
python3 -I - "$SHOTS" "$COLLAB" <<'PY'
import json
import re
import subprocess
import sys

shots, collab = sys.argv[1:]


def post(kind: str, body: str) -> int:
    payload = json.dumps({"kind": kind, "body": body})
    subprocess.run(["sh", f"{shots}/mcp.sh", "ann", "post", payload], check=True)
    out = subprocess.check_output([collab, "read", "-n", "10"], text=True)
    ids = re.findall(r"^#(\d+) ann \[", out, flags=re.M)
    assert ids, f"missing ann post in:\n{out}"
    return int(ids[-1])


def say(body: str) -> int:
    out = subprocess.check_output([collab, "say", body], text=True)
    digits = "".join(ch for ch in out if ch.isdigit())
    assert digits, f"missing message id in: {out}"
    return int(digits)


n1 = post("answer", "@robin Hazırım, kontrol ediyorum.")
n2 = say(f"@ann re #{n1}: karşılaştırma tablosunu paylaş")
post(
    "answer",
    f"@robin re #{n2}: Sağlayıcı karşılaştırma tablosu aşağıdadır. "
    "Tablodaki veriler yalnızca bu ekran denemesi içindir.\n\n"
    "| Modül / Dosya | Sağlayıcı | Bağlam Sınırı | Araç Döngüsü | Doğrulama ve Notlar |\n"
    "|---|---|---|---|---|\n"
    "| `src/harness/others/compatible.rs` | OpenAI Compatible | `262144` (`context_length`) | `POST /chat/completions` | Yalnız sahte uç nokta |\n"
    "| `src/harness/openai/responses.rs` | OpenAI Resmi | `400000` (katalog) | `POST /responses` | Örnek oturum ve harcama |\n"
    "| `src/tui/tsp/transcript.rs` | Terminal + Tern | Bilinmiyorsa uyarı | `apply_patch`, `shell` | Örnek anahtar görünümü |",
)
PY
