Feature: Background service output handling

  Scenario: Background service survives non-UTF-8 output
    # The log collector used to stop at the first byte that is not valid UTF-8
    # and drop the pipe, so the job was killed by SIGPIPE on its next write.
    Given a running supervisor
    When I delete the file "/tmp/runr-nonutf8.sh"
    And I add a file "/tmp/runr-nonutf8.sh" with:
      """
      printf '\377\376\376\n'
      sleep 1
      echo after-the-invalid-byte
      """
    And I run "runr background run -- /bin/sh /tmp/runr-nonutf8.sh"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 10 seconds
    When I run "runr background log {saved_id}"
    Then the command output should contain "after-the-invalid-byte"

  Scenario: Stop reports a job that exits cleanly on SIGTERM as Exited
    # A job that handles SIGTERM and exits 0 is not a failure.
    Given a running supervisor
    When I delete the file "/tmp/runr-trap-term.sh"
    And I add a file "/tmp/runr-trap-term.sh" with:
      """
      trap 'exit 0' TERM
      while true; do sleep 1; done
      """
    And I run "runr background run --kill-timeout 10 -- /bin/sh /tmp/runr-trap-term.sh"
    And I save the background service id from output
    And I wait for 1 seconds
    When I run "runr background stop {saved_id}"
    Then the background service status should contain "Exited" with wait 10 seconds
    When I run "runr background status {saved_id} --json"
    Then the command output should match "\"state\":\s*\"Exited\""
    And the command output should match "\"exit_code\":\s*0"
