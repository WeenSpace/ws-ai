#!/bin/sh
set -eu

git rev-parse --is-inside-work-tree >/dev/null
git status --short
