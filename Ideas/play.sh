#!/bin/sh
set -eu
printf 'Growl launch test (UTC): %s\n' "$(date -u '+%Y-%m-%dT%H:%M:%SZ')" >> growl-play-test.log
