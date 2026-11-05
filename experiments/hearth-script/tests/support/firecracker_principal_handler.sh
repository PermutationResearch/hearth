#!/bin/sh
IFS= read -r principal || exit 1
case "$principal" in
    ''|*[!A-Za-z0-9._-]*) exit 1 ;;
esac
printf '%s\n' "$principal" > /etc/ssh/principals
printf 'ok\n'
