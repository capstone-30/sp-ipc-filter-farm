#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
case ${1:-} in
    check|c|rust|comparison) exec python3 analysis/filters.py "$1" ;;
    *) exit 2 ;;
esac
