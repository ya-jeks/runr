Feature: ExecStartPre Implementation

  Scenario: ExecStartPre executes before ExecStart
    Given a running supervisor
    When I delete the file "/tmp/exec_start_pre_marker"
    And I delete the file "/tmp/exec_start_marker"
    And I add a service file "pre-start.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "touch /tmp/exec_start_pre_marker"
      ExecStart=/bin/sh -c "touch /tmp/exec_start_marker && sleep 10"
      """
    And I trigger a units refresh
    Then the file "/tmp/exec_start_pre_marker" should exist
    And the file "/tmp/exec_start_marker" should exist
    And the service "pre-start" status should be "Running"

  Scenario: Service fails if ExecStartPre fails
    Given a running supervisor
    When I delete the file "/tmp/exec_start_marker_fail"
    And I add a service file "pre-start-fail.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "exit 1"
      ExecStart=/bin/sh -c "touch /tmp/exec_start_marker_fail && sleep 10"
      Restart=no
      """
    And I trigger a units refresh
    And I wait for 2 seconds
    Then the file "/tmp/exec_start_marker_fail" should not exist
    And the service "pre-start-fail" status should be "Failed"

  Scenario: ExecStartPre is subject to TimeoutStartSec
    Given a running supervisor
    When I delete the file "/tmp/exec_start_marker_timeout"
    And I add a service file "pre-start-timeout.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "sleep 5"
      ExecStart=/bin/sh -c "touch /tmp/exec_start_marker_timeout && sleep 10"
      TimeoutStartSec=2s
      Restart=no
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the file "/tmp/exec_start_marker_timeout" should not exist
    And the service "pre-start-timeout" status should be "Failed"

  Scenario: Service restarts if ExecStartPre fails and Restart=always
    Given a running supervisor
    When I delete the file "/tmp/exec_start_marker_restart"
    And I add a service file "pre-start-restart.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "exit 1"
      ExecStart=/bin/sh -c "touch /tmp/exec_start_marker_restart && sleep 10"
      Restart=always
      RestartSec=1s
      """
    And I trigger a units refresh
    Then the service "pre-start-restart" status should be "Backoff"
    # The service used to stay in Backoff forever: the restart must really happen.
    And the service "pre-start-restart" restart count should be at least 2

  Scenario: Errors in ExecStartPre are ignored if it starts with "-"
    Given a running supervisor
    When I delete the file "/tmp/exec_start_pre_marker_ignored"
    And I delete the file "/tmp/exec_start_marker_ignored"
    And I add a service file "pre-start-ignore.service" with:
      """
      [Service]
      ExecStartPre=-/bin/sh -c "touch /tmp/exec_start_pre_marker_ignored && exit 1"
      ExecStart=/bin/sh -c "touch /tmp/exec_start_marker_ignored && sleep 10"
      Restart=no
      """
    And I trigger a units refresh
    And I start the service "pre-start-ignore"
    Then the file "/tmp/exec_start_pre_marker_ignored" should exist
    And the file "/tmp/exec_start_marker_ignored" should exist
    And the service "pre-start-ignore" status should be "Running"
