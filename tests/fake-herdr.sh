#!/bin/sh
# Stand-in for herdr in the muster test suite.
#
# Every call is appended to $HERDR_LOG in the order it arrives, so a test can
# assert what muster asked for and in which order. The answers copy the shapes
# muster reads out of the real herdr.
#
# The environment steers the parts a test needs to vary:
#   FAKE_CLAUDE_PID    the process `pane process-info` reports in the pane
#   FAKE_CLOSE_KILLS   whether `pane close` ends that process (default 1)
#   FAKE_CLOSE_DELAY   seconds `pane close` takes to end it, asynchronously,
#                      so a caller that does not wait is caught starting a
#                      second agent while the first one still runs
#   FAKE_BUSY_PANE     a pane that never comes to a prompt: it reports a shell
#                      with work in front of it, which is what a freshly made
#                      pane looks like while its shell is still starting
#   FAKE_START_FAILS   how `agent start` fails: `timeout` leaves the agent
#                      running in the pane, as herdr does when the agent never
#                      comes to wait for input; `dead` leaves nothing running
#
# FAKE_CLAUDE_PID stands for the caller's pane, w0:p1. Any other pane holds a
# claude only once `agent start` put one there.

printf '%s\n' "$*" >> "$HERDR_LOG"

case "$1 $2" in
"workspace create")
	echo '{"result":{"workspace":{"workspace_id":"w1"},"root_pane":{"pane_id":"w1:p1"}}}'
	;;
"pane process-info")
	if [ -n "${FAKE_BUSY_PANE:-}" ] && [ "$4" = "$FAKE_BUSY_PANE" ]; then
		echo '{"result":{"process_info":{"shell_pid":1,"foreground_processes":[{"pid":1,"argv":["/bin/fish"]},{"pid":2,"argv":["/bin/sh","-c","sleep 7"]}]}}}'
	elif [ "$4" = w0:p1 ] && [ -n "${FAKE_CLAUDE_PID:-}" ]; then
		printf '{"result":{"process_info":{"foreground_processes":[{"pid":%s,"argv":["/nix/store/x/bin/claude","--resume","s-1"]}]}}}\n' "$FAKE_CLAUDE_PID"
	elif [ -e "$HERDR_LOG.started-$4" ]; then
		echo '{"result":{"process_info":{"foreground_processes":[{"pid":4242,"argv":["/nix/store/x/bin/claude","--resume","s-1"]}]}}}'
	else
		echo '{"result":{"process_info":{"foreground_processes":[{"pid":1,"argv":["/bin/fish"]}]}}}'
	fi
	;;
"pane close")
	if [ "${FAKE_CLOSE_KILLS:-1}" = 1 ] && [ -n "${FAKE_CLAUDE_PID:-}" ]; then
		# Detached from this call's pipes, so closing returns at once and the
		# process goes on living for as long as the test asked.
		(
			sleep "${FAKE_CLOSE_DELAY:-0}"
			kill -9 "$FAKE_CLAUDE_PID" 2>/dev/null
		) >/dev/null 2>&1 &
	fi
	echo '{"result":{"type":"ok"}}'
	;;
"agent start")
	pane=$7
	if [ "${FAKE_START_FAILS:-}" != dead ]; then
		: > "$HERDR_LOG.started-$pane"
	fi
	if [ -n "${FAKE_START_FAILS:-}" ]; then
		echo '{"error":{"code":"timeout","message":"timed out waiting for agent startup"}}' >&2
		exit 1
	fi
	echo '{"result":{"agent":{"agent":"claude"}}}'
	;;
*)
	echo '{"result":{"type":"ok"}}'
	;;
esac
