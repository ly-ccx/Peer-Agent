#!/bin/sh
set -eu
case "$1:${2-}" in
  --version:) printf '%s\n' 'codex-cli 0.174.0' ;;
  app-server:--stdio)
    read -r initialize
    printf '%s\n' '{"id":1,"result":{"userAgent":"reprobe-fixture"}}'
    read -r initialized
    read -r catalog
    case "$catalog" in
      *'"method":"model/list"'*) printf '%s\n' '{"id":2,"result":{"data":[{"model":"gpt-5.5","hidden":false,"supportedReasoningEfforts":[]}],"nextCursor":null}}' ;;
      *) exit 98 ;;
    esac
    ;;
  app-server:generate-json-schema)
    mkdir "$4/v2"
    printf '%s\n' '{"properties":{"model":{},"sandbox":{},"approvalPolicy":{},"approvalsReviewer":{},"cwd":{}}}' > "$4/v2/ThreadStartParams.json"
    printf '%s\n' '{"properties":{"threadId":{},"input":{},"model":{},"effort":{}}}' > "$4/v2/TurnStartParams.json"
    printf '%s\n' '{"properties":{"threadId":{},"turnId":{}}}' > "$4/v2/TurnInterruptParams.json"
    ;;
  *) exit 99 ;;
esac
