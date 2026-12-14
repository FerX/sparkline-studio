set -eu
app=$1
file=$2
python3 scripts/archive-macos-app.py "$app" --output "$file"
python3 - "$file" <<'END'
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], "a") as z:
    z.writestr("portable.flag", b"")
END
