Feature: enable and disable
  `runr enable` and `runr disable` change the unit file, for timers as well as
  for services, and a path is never accepted as the name of a unit.

  Scenario: disable overrides the StartOnBoot alias
    Given a running supervisor
    When I add a service file "alias-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      StartOnBoot=true
      """
    Then the service "alias-svc" status should be "Running"

    When I run "runr is-enabled alias-svc" expecting exit code 0
    And I run "runr disable alias-svc"
    Then the command stdout should be empty

    # `Autostart=no` used to be inserted above the unchanged `StartOnBoot=true`
    # line and lost against it.
    When I run "runr is-enabled alias-svc" expecting exit code 1
    Then the command output should contain "disabled"

    # The change reaches the running service without restarting it.
    When I run "runr daemon-reload"
    Then the service "alias-svc" status should be "Running"
    When I run "runr is-enabled alias-svc" expecting exit code 1
    And I run "runr enable alias-svc"
    Then the command stdout should be empty
    When I run "runr is-enabled alias-svc" expecting exit code 0
    Then the command output should contain "enabled"

  Scenario: enable and disable a timer change its unit file
    Given a running supervisor
    When I add a service file "endis-job.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo hello"
      Type=oneshot
      """
    And I add a timer file "endis-job.timer" with:
      """
      [Timer]
      OnCalendar=daily
      Autostart=no
      """
    And I run "runr daemon-reload"

    When I run "runr is-enabled endis-job.timer" expecting exit code 1
    Then the command output should contain "disabled"

    # Without `--now` this used to do nothing at all.
    When I run "runr enable endis-job.timer"
    Then the command stdout should be empty
    When I run "runr is-enabled endis-job.timer" expecting exit code 0
    Then the command output should contain "enabled"

    When I run "runr disable endis-job.timer"
    Then the command stdout should be empty
    When I run "runr is-enabled endis-job.timer" expecting exit code 1
    Then the command output should contain "disabled"

  Scenario: enabling an unknown unit fails and says so
    Given a running supervisor
    When I run "runr enable no-such-unit.service" expecting failure
    Then the command output should contain "not found"

  Scenario: a path is not accepted as the name of a unit
    Given a running supervisor
    When I run "runr status ../../etc/passwd.service" expecting failure
    Then the command output should contain "invalid unit name"
    When I run "runr cat ../../etc/passwd" expecting failure
    Then the command output should contain "invalid unit name"
    When I run "runr enable ../../etc/passwd.service" expecting failure
    Then the command output should contain "invalid unit name"

  Scenario: enable --now starts a timer that was not scheduled
    Given a running supervisor
    When I delete the artifact "/tmp/runr-enable-now-marker"
    And I add a service file "enable-now-job.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr-enable-now-marker"
      Type=oneshot
      Autostart=no
      """
    # Fires every five seconds, but is not scheduled with Autostart=no.
    And I add a timer file "enable-now.timer" with:
      """
      [Timer]
      OnCalendar=*:*:0/5
      Unit=enable-now-job.service
      Autostart=no
      """
    And I run "runr daemon-reload"
    When I wait for 2 seconds
    Then the artifact "/tmp/runr-enable-now-marker" should not exist
    # The timer used to be marked started without ever firing.
    When I run "runr enable enable-now.timer --now"
    Then the artifact "/tmp/runr-enable-now-marker" should exist with wait 10 seconds
    When I run "runr timer-history enable-now"
    Then the command output should contain "SUCCESS"

  Scenario: start schedules a timer that was not scheduled
    Given a running supervisor
    When I delete the artifact "/tmp/runr-start-now-marker"
    And I add a service file "start-now-job.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr-start-now-marker"
      Type=oneshot
      Autostart=no
      """
    And I add a timer file "start-now.timer" with:
      """
      [Timer]
      OnCalendar=*:*:0/5
      Unit=start-now-job.service
      Autostart=no
      """
    And I run "runr daemon-reload"
    When I run "runr start start-now.timer"
    Then the artifact "/tmp/runr-start-now-marker" should exist with wait 10 seconds
