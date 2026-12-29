#!/bin/sh
# Runs as root at the login window (LoginWindow-session agent). Tries two ways to log
# the user in with no synthetic input, one per loginwindow restart:
#   A: autologin via /etc/kcpassword (FileVault may veto it)
#   B: swap loginwindow:login for our authorization-plugin mechanism
# Each restart of loginwindow may restart this agent, so progress lives in $D/state.
# If login succeeds this agent is killed mid-test: uninstall.sh (or the next
# login-window run, state "done") puts everything back.
D=/var/db/macrdp-autologin
OUT=/Users/Shared/macrdp-autologin-out
mkdir -p $OUT; LOG=$OUT/run.log
log() { echo "$(date -u +%FT%TZ) $*" >> $LOG; }
restore_rule() { [ -f $D/rule.bak ] && security authorizationdb write system.login.console < $D/rule.bak 2>>$LOG && rm -f $D/rule.bak && log "rule restored"; }
clean_a() { rm -f /etc/kcpassword; defaults delete /Library/Preferences/com.apple.loginwindow autoLoginUser 2>/dev/null; }

state=$(cat $D/state 2>/dev/null || echo none)
log "start pid=$$ state=$state"
waited=
if [ "$state" = none ]; then
  sleep 10
  cp $D/kcpassword /etc/kcpassword && chmod 600 /etc/kcpassword
  defaults write /Library/Preferences/com.apple.loginwindow autoLoginUser -string "$(head -1 $D/creds)"
  echo A > $D/state; log "A: kcpassword + autoLoginUser set, restarting loginwindow"
  killall loginwindow; sleep 25; waited=1
  state=A
fi
if [ "$state" = A ]; then
  [ "$waited" ] || sleep 25
  log "A: still at login window -> kcpassword autologin FAILED"; clean_a
  security authorizationdb read system.login.console > $D/rule.bak 2>/dev/null
  sed 's|<string>loginwindow:login</string>|<string>MacrdpAutoLogin:creds,privileged</string>|' $D/rule.bak > $D/rule.mod
  security authorizationdb write system.login.console < $D/rule.mod 2>>$LOG
  echo B > $D/state; log "B: rule swapped, restarting loginwindow"
  killall loginwindow; sleep 25; waited=1
  state=B
fi
if [ "$state" = B ]; then
  [ -f $D/creds ] && [ ! "$waited" ] && sleep 25
  if [ -f $D/creds ]; then log "B: creds never consumed -> plugin did not run"; else log "B: creds consumed but still at login window -> login FAILED"; fi
  echo done > $D/state
fi
restore_rule; clean_a; rm -f $D/creds $D/kcpassword
log "done (state=$(cat $D/state))"
