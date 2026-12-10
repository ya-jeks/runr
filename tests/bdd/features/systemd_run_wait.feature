@systemd-run
Feature: systemd-run --wait exit code

  `systemd-run --wait` must not report a job that was killed by a signal as a
  success: its exit code is passed to the caller like a shell does it (128 + signal).

  Scenario: --wait reports a job killed by SIGKILL as failure
    Given a running supervisor
    When I delete the file "/tmp/runr-sigkill.sh"
    And I add a file "/tmp/runr-sigkill.sh" with:
      """
      kill -9 $$
      """
    And I run systemd-run with arguments "--wait -q -- /bin/sh /tmp/runr-sigkill.sh" expecting exit code 137

  Scenario: --wait reports a job killed by SIGTERM as failure
    Given a running supervisor
    When I delete the file "/tmp/runr-sigterm.sh"
    And I add a file "/tmp/runr-sigterm.sh" with:
      """
      kill -15 $$
      """
    And I run systemd-run with arguments "--wait -q -- /bin/sh /tmp/runr-sigterm.sh" expecting exit code 143

  Scenario: --wait passes the exit code of a failing job
    Given a running supervisor
    When I delete the file "/tmp/runr-exit3.sh"
    And I add a file "/tmp/runr-exit3.sh" with:
      """
      exit 3
      """
    And I run systemd-run with arguments "--wait -q -- /bin/sh /tmp/runr-exit3.sh" expecting exit code 3
