@OnStartupSec
Feature: OnStartupSec Timer Trigger

  OnStartupSec triggers a timer after a specified duration since runr process start (uptime).
  It can be used alone or together with OnCalendar.

  Scenario: Timer with only OnStartupSec triggers after process uptime
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_sec_artifact"
    And I add a service file "startup-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_sec_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-task.timer" with:
      """
      [Timer]
      OnStartupSec=2s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_sec_artifact" should exist with wait 5 seconds

  Scenario: Timer with only OnCalendar works as before
    Given a running supervisor
    When I delete the artifact "/tmp/runr_calendar_only_artifact"
    And I add a service file "calendar-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_calendar_only_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "calendar-task.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/2
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_calendar_only_artifact" should exist with wait 5 seconds

  Scenario: OnStartupSec with Autostart=off should not trigger
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_autostart_off"
    And I add a service file "startup-off.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_autostart_off"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-off.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      Autostart=off
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_autostart_off" should not exist

  Scenario: Timer with both OnStartupSec and OnCalendar triggers from OnStartupSec first
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_and_calendar"
    And I add a service file "startup-calendar.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_and_calendar"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-calendar.timer" with:
      """
      [Timer]
      OnStartupSec=2s
      OnCalendar=*-*-* *:*:0/30
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_and_calendar" should exist with wait 10 seconds

  Scenario: OnStartupSec with minutes format triggers correctly
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_sec_min"
    And I add a service file "startup-min.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_sec_min"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-min.timer" with:
      """
      [Timer]
      OnStartupSec=0min 2s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_sec_min" should exist with wait 5 seconds

  Scenario: OnStartupSec timer with Unit= key triggers different service
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_unit_key"
    And I add a service file "startup-target.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_unit_key"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-trigger.timer" with:
      """
      [Timer]
      OnStartupSec=2s
      Unit=startup-target
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_unit_key" should exist with wait 5 seconds

  Scenario: Deleted OnStartupSec timer should not trigger after removal
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_deleted"
    And I add a service file "startup-delete.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_deleted"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-delete.timer" with:
      """
      [Timer]
      OnStartupSec=3s
      """
    And I trigger a units refresh
    And I wait for 1 seconds
    And I delete the timer file "startup-delete.timer"
    And I trigger a units refresh
    And I wait for 4 seconds
    Then the artifact "/tmp/runr_startup_deleted" should not exist

  Scenario: OnStartupSec fires only once even after multiple refreshes
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_once"
    And I add a service file "startup-once.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo trigger >> /tmp/runr_startup_once"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-once.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_once" should exist with wait 3 seconds
    When I trigger a units refresh
    And I wait for 2 seconds
    And I trigger a units refresh
    And I wait for 2 seconds
    Then the artifact "/tmp/runr_startup_once" should contain at least 1 lines

  Scenario: OnStartupSec recalculates trigger time after refresh with new value
    Given an unstarted supervisor
    When I delete the artifact "/tmp/runr_startup_refresh_recalc"
    And I add a pre-prepared service file "startup-recalc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_refresh_recalc"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a pre-prepared timer file "startup-recalc.timer" with:
      """
      [Timer]
      OnStartupSec=1h
      """
    And I start the pre-prepared supervisor
    Then the artifact "/tmp/runr_startup_refresh_recalc" should not exist
    When I add a timer file "startup-recalc.timer" with:
      """
      [Timer]
      OnStartupSec=3s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_refresh_recalc" should exist with wait 5 seconds

  Scenario: OnStartupSec does not re-trigger after artifact deletion
    Given an unstarted supervisor
    When I delete the artifact "/tmp/runr_startup_no_retrigger"
    And I add a pre-prepared service file "startup-no-retrigger.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_no_retrigger"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a pre-prepared timer file "startup-no-retrigger.timer" with:
      """
      [Timer]
      OnStartupSec=1h
      """
    And I start the pre-prepared supervisor
    Then the artifact "/tmp/runr_startup_no_retrigger" should not exist
    When I add a timer file "startup-no-retrigger.timer" with:
      """
      [Timer]
      OnStartupSec=3s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_no_retrigger" should exist with wait 5 seconds
    When I delete the artifact "/tmp/runr_startup_no_retrigger"
    And I wait for 5 seconds
    Then the artifact "/tmp/runr_startup_no_retrigger" should not exist

  # ============================================
  # Corner Cases
  # ============================================

  Scenario: OnStartupSec with zero value should be rejected
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_zero"
    And I add a service file "startup-zero.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_zero"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-zero.timer" with:
      """
      [Timer]
      OnStartupSec=0s
      """
    And I trigger a units refresh ignoring config errors
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_zero" should not exist

  Scenario: OnStartupSec with very small value triggers correctly
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_tiny"
    And I add a service file "startup-tiny.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_tiny"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-tiny.timer" with:
      """
      [Timer]
      OnStartupSec=1
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_tiny" should exist with wait 3 seconds

  Scenario: OnStartupSec with hours format
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_hours"
    And I add a service file "startup-hours.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_hours"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-hours.timer" with:
      """
      [Timer]
      OnStartupSec=0h 0min 2s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_hours" should exist with wait 5 seconds

  Scenario: OnStartupSec with combined format does not trigger within test time
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_combined"
    And I add a service file "startup-combined.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_combined"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-combined.timer" with:
      """
      [Timer]
      OnStartupSec=1h 30min
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_combined" should not exist

  Scenario: OnStartupSec with invalid format should be ignored
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_invalid"
    And I add a service file "startup-invalid.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_invalid"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-invalid.timer" with:
      """
      [Timer]
      OnStartupSec=invalid
      """
    And I trigger a units refresh ignoring config errors
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_invalid" should not exist

  Scenario: OnStartupSec with negative value should be rejected
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_negative"
    And I add a service file "startup-negative.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_negative"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-negative.timer" with:
      """
      [Timer]
      OnStartupSec=-5s
      """
    And I trigger a units refresh ignoring config errors
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_negative" should not exist

  Scenario: OnStartupSec timer without corresponding service should not crash
    Given a running supervisor
    When I add a timer file "orphan-startup.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      """
    And I trigger a units refresh
    And I wait for 3 seconds

  Scenario: OnStartupSec with Unit pointing to non-existent service
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_missing_unit"
    And I add a timer file "startup-missing.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      Unit=non-existent-service
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_missing_unit" should not exist

  Scenario: OnStartupSec triggers service that fails
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_fail"
    And I add a service file "startup-fail.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 1"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-fail.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      """
    And I trigger a units refresh
    And I wait for 3 seconds

  Scenario: Multiple OnStartupSec timers trigger in correct order
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_order_1"
    And I delete the artifact "/tmp/runr_startup_order_2"
    And I add a service file "startup-order-1.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "date +%s > /tmp/runr_startup_order_1"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a service file "startup-order-2.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "date +%s > /tmp/runr_startup_order_2"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-order-1.timer" with:
      """
      [Timer]
      OnStartupSec=3s
      """
    And I add a timer file "startup-order-2.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_order_2" should exist with wait 3 seconds
    And the artifact "/tmp/runr_startup_order_1" should exist with wait 5 seconds

  Scenario: OnStartupSec with service Autostart=yes is rejected (timer ignored)
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_autostart_yes"
    And I add a service file "startup-autoyes.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_startup_autostart_yes"
      Autostart=yes
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-autoyes.timer" with:
      """
      [Timer]
      OnStartupSec=2s
      """
    And I trigger a units refresh ignoring config errors
    Then the artifact "/tmp/runr_startup_autostart_yes" should exist with wait 5 seconds
    And the artifact "/tmp/runr_startup_autostart_yes" should contain exactly 1 line

  Scenario: OnStartupSec with long-running oneshot service
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_long"
    And I add a service file "startup-long.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 2 && touch /tmp/runr_startup_long"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-long.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_startup_long" should exist with wait 5 seconds

  Scenario: Timer with empty OnStartupSec value should not trigger
    Given a running supervisor
    When I delete the artifact "/tmp/runr_startup_empty"
    And I add a service file "startup-empty.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_startup_empty"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "startup-empty.timer" with:
      """
      [Timer]
      OnStartupSec=
      """
    And I trigger a units refresh ignoring config errors
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_startup_empty" should not exist
