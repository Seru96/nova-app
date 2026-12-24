#!/usr/bin/env bash
# Inicializa Nova: comprueba herramientas, instala dependencias, crea el
# repositorio en GitHub con GitHub CLI y hace el primer push.
#
# Uso: ./init_repo.sh [nombre-del-repo] [private|public]
set -euo pipefail

REPO_NAME="${1:-nova-app}"
VISIBILITY="${2:-private}"
cd "$(dirname "$0")"

say()  { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mError:\033[0m %s\n' "$*" >&2; exit 1; }

case "$VISIBILITY" in
  private|public) ;;
  *) fail "La visibilidad debe ser 'private' o 'public', no '$VISIBILITY'." ;;
esac

say "Comprobando herramientas"
for tool in git gh node npm cargo cmake; do
  command -v "$tool" >/dev/null 2>&1 || fail "Falta '$tool'. Consulta la sección Requisitos de README.md."
done
gh auth status >/dev/null 2>&1 || fail "Inicia sesión primero con: gh auth login"

# Con el código ya presente solo se completan las carpetas. Si el script se
# ejecuta suelto en una carpeta vacía, parte de la plantilla oficial de Tauri v2.
if [ ! -f src-tauri/Cargo.toml ]; then
  say "No hay código de Nova aquí: creando un proyecto Tauri v2 nuevo"
  TMP_DIR="$(mktemp -d)"
  trap 'rm -rf "$TMP_DIR"' EXIT
  (cd "$TMP_DIR" && npm create --yes tauri-app@latest -- nova --template react-ts --manager npm --identifier com.nova.brain --yes)
  cp -Rn "$TMP_DIR/nova/." .
fi
mkdir -p src src-tauri/src src-tauri/capabilities src-tauri/icons .github/workflows docs

say "Instalando dependencias de Node"
npm install

if [ ! -d .git ]; then
  say "Inicializando Git"
  git init -b main
fi
git add -A
if ! git diff --cached --quiet; then
  git commit -m "Nova: primera versión"
fi
git branch -M main

if git remote get-url origin >/dev/null 2>&1; then
  say "El remoto 'origin' ya existe: subiendo cambios"
  git push -u origin main
else
  say "Creando el repositorio $REPO_NAME ($VISIBILITY) en GitHub"
  gh repo create "$REPO_NAME" "--$VISIBILITY" --source=. --remote=origin --push
fi

say "Listo: $(gh repo view --json url --jq .url)"
echo "Para publicar instaladores:  git tag v0.1.0 && git push origin v0.1.0"
