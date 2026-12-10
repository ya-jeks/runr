Feature: daemon-reload with a broken unit file

  A unit file that becomes invalid must not take its running service down.
  The last loaded configuration stays in effect, other changes are applied,
  and the error is reported to the operator instead of being only a log line.
  A unit file that never loaded shows up as a failed unit in `runr list-units`.

  Scenario: Running service keeps running when its unit file becomes invalid
    Given a running supervisor
    When I delete the artifact "/tmp/reload-broken-marker"
    And I add a service file "reload-broken.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/reload-broken-marker; sleep 120"
      Restart=always
      """
    And I trigger a units refresh
    Then the service "reload-broken" status should be "Running"
    And I save the PID of service "reload-broken" as "before"
    # A typo in the unit file of the running service (unknown key).
    When I add an invalid service file "reload-broken.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/reload-broken-marker; sleep 120"
      Restart=always
      ExecStopPost=/bin/true
      """
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "could not be loaded"
    And the command output should contain "ExecStopPost"
    And the service "reload-broken" status should be "Running"
    And the PID of service "reload-broken" should equal saved "before"
    When I run "runr list-units"
    Then the command output should contain "CONFIG ERROR"

  Scenario: Broken unit file is reported and other changes are still applied
    Given a running supervisor
    When I delete the artifact "/tmp/reload-applied-marker"
    And I add a service file "reload-applied.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/reload-applied-marker; sleep 120"
      Restart=no
      """
    And I add an invalid service file "reload-broken-new.service" with:
      """
      [Service]
      ExecStart=/bin/sleep 120
      No_Such_Key=1
      """
    # The broken file keeps being reported on every reload until it is fixed.
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "reload-broken-new.service"
    And the artifact "/tmp/reload-applied-marker" should exist with wait 5 seconds
    # The unit is not running, but it is visible together with the reason.
    When I run "runr list-units"
    Then the command output should contain "reload-broken-new.service"
    And the command output should contain "Failed"
    And the command output should contain "No_Such_Key"
    And the service "reload-applied" status should be "Running"

  Scenario: Broken timer file is reported as well
    Given a running supervisor
    When I add a timer file "reload-broken-timer.timer" with:
      """
      [Timer]
      OnCalendar=not-a-calendar-expression
      """
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "reload-broken-timer.timer"
    And the timer "reload-broken-timer" should not be loaded
