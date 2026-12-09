Feature: Unit file syntax
  A mistake in a unit file is reported instead of being ignored.

  Scenario: A line without "=" is reported instead of being ignored
    Given a running supervisor
    When I delete the artifact "/tmp/runr-typo-line-marker"
    # `Restart no` is not `Restart=no`. The line used to be skipped silently.
    When I add an invalid service file "typo-line.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr-typo-line-marker; sleep 100"
      Restart no
      """
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "typo-line.service"
    And the command output should contain "not a Key=Value assignment: Restart no"
    # The unit is refused as a whole: it must not run with other settings
    # than the ones written in the file.
    When I run "runr list-units"
    Then the command output should contain "typo-line.service"
    And the command output should contain "Failed"
    And the artifact "/tmp/runr-typo-line-marker" should not exist

  Scenario: A timer line without "=" is reported as well
    Given a running supervisor
    # `Autostart no` used to be skipped and the timer was started anyway.
    When I add an invalid timer file "typo-line.timer" with:
      """
      [Timer]
      OnCalendar=daily
      Autostart no
      """
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "typo-line.timer"
    And the command output should contain "not a Key=Value assignment: Autostart no"
    And the timer "typo-line" should not be loaded

  Scenario: An empty argument of ExecStart is passed on to the command
    Given a running supervisor
    When I delete the directory "/tmp/runr-empty-arg"
    # The service gets `sh -c <script> x "" second`: the first argument after
    # the script is `$0`, so `$1` is empty and `$2` is `second`. The empty
    # argument used to vanish and `$1` was `second`.
    When I add a service file "empty-arg.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "printf '%s\n' \"arg1=[$1] arg2=[$2]\" > /tmp/runr-empty-arg/output.log; sleep 100" x "" second
      Autostart=yes

      [Log]
      Directory=/tmp/runr-empty-arg
      """
    And I trigger a units refresh
    Then the service "empty-arg" status should be "Running"
    And the log file "/tmp/runr-empty-arg/output.log" should contain "arg1=[] arg2=[second]"
