#!/usr/bin/env bash
# Fetches VS Code's built-in extensions (grammars, language configurations, themes, snippets, Seti file
# icons) into reference/vscode/extensions — the declarative files SabiCode reads natively. Only the
# `extensions/` folder of the pinned commit is downloaded (sparse, shallow, blobs on demand), without the
# extensions SabiCode strips (Copilot / chat, account providers, notebooks, VS Code's own test fixtures).
#
#   bash scripts/fetch-extensions.sh       # Linux, macOS, Git Bash on Windows
#
# A full reference checkout (used when porting code) already contains this folder; the script then exits.
set -euo pipefail

VSCODE_COMMIT="${VSCODE_COMMIT:-20c481e4c47cbf67cd409a8f309ade35ae80a02b}"   # VS Code 1.148.0
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/reference/vscode"

if [ -d "$DEST/extensions/theme-defaults" ]; then
  echo "reference/vscode/extensions already present"
  exit 0
fi

mkdir -p "$DEST"
cd "$DEST"
git init -q
git remote add origin https://github.com/microsoft/vscode 2>/dev/null || true
# `dir/**` patterns are anchored to the repository root without a leading `/` (which Git Bash would
# rewrite into a Windows path).
git sparse-checkout set --no-cone --stdin <<'PATTERNS'
extensions/**
!extensions/copilot/**
!extensions/github/**
!extensions/github-authentication/**
!extensions/ipynb/**
!extensions/microsoft-authentication/**
!extensions/notebook-renderers/**
!extensions/prompt-basics/**
!extensions/simple-browser/**
!extensions/tunnel-forwarding/**
!extensions/vscode-api-tests/**
!extensions/vscode-colorize-perf-tests/**
!extensions/vscode-colorize-tests/**
!extensions/vscode-test-resolver/**
PATTERNS
git fetch -q --depth 1 --filter=blob:none origin "$VSCODE_COMMIT"
git checkout -q FETCH_HEAD
echo "fetched $(ls extensions | wc -l | tr -d ' ') built-in extensions at ${VSCODE_COMMIT:0:11}"
