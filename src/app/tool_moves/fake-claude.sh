#!/bin/sh
if [ "$1" = auth ]; then printf '%s\n' '{"loggedIn":false}'; exit; fi
while [ "$#" -gt 0 ]; do
    case "$1" in
        --session-id) session=$2; shift ;;
        --resume) resumed=$2; shift ;;
        --mcp-config) mcp=$2; shift ;;
    esac
    shift
done
id=${session:-$resumed}
[ -n "$id" ] || exit 1
[ -z "$session" ] || [ ! -e "$FAKE_DIR/fail-new" ] || exit 1
printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$id"
while IFS= read -r line; do
    case "$line" in *'"type":"user"'*) ;; *) continue ;; esac
    printf '{"resume":"%s","tools":%s,"wire":%s}\n' "$resumed" "$mcp" "$line" >> "$FAKE_INPUT"
    case "$line" in
        *'"content":"/compact '*)
            printf '{"type":"system","subtype":"compact_boundary","session_id":"%s"}\n' "$id"
            if [ "$FAKE_NO_SUMMARY" != true ]; then
                printf '%s%s%s\n' '{"type":"user","session_id":"' "$id" '","isSynthetic":true,"message":{"content":"This session is being continued from a previous conversation.\nSummary:\nThe last step was to review the report.\n\nIf you need specific details from before compaction: fake-pointer"}}'
            fi
            ;;
    esac
    uuid=
    if [ -n "$session" ]; then
        uuid=${line##*\"uuid\":\"}
        uuid=${uuid%%\"*}
        printf '%s,"sessionId":"%s"}\n' "${line%?}" "$id" >> "$FAKE_DIR/$id.jsonl"
        [ ! -e "$FAKE_DIR/exit-after-write" ] || exit
    fi
    printf '{"type":"result","session_id":"%s","user_message_uuids":["%s"],"is_error":false}\n' "$id" "$uuid"
done
