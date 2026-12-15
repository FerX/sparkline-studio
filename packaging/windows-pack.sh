set -eu
cd /tmp
dir=SparkLine-Studio-Windows-x64-783
unzip -qo "/out/$dir.zip"
cp -a "$dir" win783
python3 - <<'PY'
from pathlib import Path
root=Path("win783")
with open("remove783.nsh","w") as out:
 for p in sorted(root.rglob("*"),reverse=True):
  name=str(p.relative_to(root)).replace("/",chr(92))
  assert all(c not in name for c in '$"\n')
  print(('RMDir' if p.is_dir() else 'Delete')+' "$INSTDIR'+chr(92)+name+'"',file=out)
PY
makensis -V2 /work/setup.nsi
file /out/*Setup.exe
touch "$dir/portable.flag"
zip -qr "/out/$dir-Portable.zip" "$dir"
