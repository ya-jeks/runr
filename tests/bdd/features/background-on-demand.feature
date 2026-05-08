Feature: Background on demand services

  Scenario: Create background service returns UUID
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    Then the command output should contain "ID"
    And the command output should match "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"

  Scenario: Background service status shows Running
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I run "runr background list"
    Then the command output should contain "Running"

  Scenario: Get status after quick exit with true command
    Given a running supervisor
    When I run "runr background run -- /usr/bin/true"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 5 seconds

  Scenario: Get status after quick exit with false command
    Given a running supervisor
    When I run "runr background run -- /usr/bin/false"
    And I save the background service id from output
    Then the background service status should contain "Failed" with wait 5 seconds

  Scenario: Exit code is captured for successful command (true)
    # When a background process exits with code 0, the exit code should be captured and displayed.
    Given a running supervisor
    When I run "runr background run -- /usr/bin/true"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 5 seconds
    And the command output should contain "0"

  Scenario: Exit code is captured for failed command (false)
    # When a background process exits with non-zero code, the exit code should be captured and displayed.
    Given a running supervisor
    When I run "runr background run -- /usr/bin/false"
    And I save the background service id from output
    Then the background service status should contain "Failed" with wait 5 seconds
    And the command output should contain "1"

  Scenario: List all background services
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I run "runr background run -- /bin/sleep 120"
    And I run "runr background list"
    Then the command output should contain "Running"

  Scenario: Background service with working directory
    Given a running supervisor
    When I run "runr background run --cwd /tmp -- /bin/sleep 30"
    Then the command output should contain "ID"

  Scenario: Background service with environment variables
    Given a running supervisor
    When I run "runr background run --env TEST_VAR=hello -- /bin/sleep 30"
    Then the command output should contain "ID"

  Scenario: Background service with cgroup_procs_path writes PID to file
    Given a running supervisor
    When I add a file "/tmp/runr-test-cgroup/cgroup.procs" with:
      """
      """
    And I run "runr background run --cgroup-procs-path /tmp/runr-test-cgroup/cgroup.procs -- /bin/sleep 30"
    Then the command output should match "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
    And the file "/tmp/runr-test-cgroup/cgroup.procs" should exist
    And the file "/tmp/runr-test-cgroup/cgroup.procs" should match a PID

  @linux_only
  Scenario: Background service runs in its own session (setsid)
    # Detached processes should be fully autonomous with their own session.
    # This ensures they are not affected by signals sent to the parent's session.
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    Then the command output should match "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
    And the background process should have its own session

  Scenario: Stop a running background service
    # Stop command kills the process and marks it as Failed with exit signal.
    # Silent on success (no output).
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I save the background service id from output
    And I run "runr background stop {saved_id}"
    Then the background service status should contain "Failed" with wait 5 seconds

  Scenario: Stop an already exited background service
    # Stop on already exited service returns success silently.
    Given a running supervisor
    When I run "runr background run -- /usr/bin/true"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 5 seconds
    When I run "runr background stop {saved_id}"

  Scenario: Stop a non-existent background service
    # Stop on non-existent service should return error via resolve_bg_id.
    Given a running supervisor
    When I run "runr background stop non-existent-id" expecting failure
    Then the command output should contain "No background service matching"

  Scenario: List background services sorted by creation date
    # Background services should be listed in creation order (oldest first).
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I append the background service id from output to saved list
    And I wait for 1 seconds
    When I run "runr background run -- /bin/sleep 60"
    And I append the background service id from output to saved list
    And I wait for 1 seconds
    When I run "runr background run -- /bin/sleep 60"
    And I append the background service id from output to saved list
    And I run "runr background list"
    Then the background services should be listed in creation order

  Scenario: List shows started_at and finished_at timestamps
    # Background list should display STARTED_AT and FINISHED_AT columns.
    Given a running supervisor
    When I run "runr background run -- /usr/bin/true"
    And I save the background service id from output
    Then the background service status should contain "Exited" with wait 5 seconds
    When I run "runr background list"
    Then the command output should contain "STARTED_AT"
    And the command output should contain "FINISHED_AT"
    And the command output should match "[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}"

  Scenario: Kill a running background service
    # Kill command for background tasks (TERM/KILL) is silent on success.
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I save the background service id from output
    And I run "runr background kill {saved_id} --sig kill"
    Then the background service status should contain "Failed" with wait 5 seconds

  Scenario: Kill background task with unsupported signal
    Given a running supervisor
    When I run "runr background run -- /bin/sleep 60"
    And I save the background service id from output
    And I run "runr background kill {saved_id} --sig hup" expecting failure
    Then the command output should contain "Background tasks only support TERM and KILL signals"
