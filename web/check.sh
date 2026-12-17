#!/bin/sh
set -eu

cd "$(dirname "$0")"
. ./deps.sh
npm run check
