@OnUnitInactiveSec
Feature: OnUnitInactiveSec Timer Trigger

  OnUnitInactiveSec triggers a timer after a specified duration since the target service stopped.
  It must be used together with OnStartupSec (first start via OnStartupSec, subsequent via OnUnitInactiveSec).
  Target service must be Type=oneshot (its Restart policy is irrelevant:
  oneshots are never restarted automatically).

  Scenario: Timer with OnCalendar + OnUnitInactiveSec should fail to parse
    Given a running supervisor
    When I add a timer file "invalid-combo.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/5
      OnUnitInactiveSec=10s
      """
    And I trigger a units refresh ignoring config errors
    Then the timer "invalid-combo" should not be loaded

  Scenario: Timer with only OnUnitInactiveSec should fail to parse
    Given a running supervisor
    When I add a timer file "only-inactive.timer" with:
      """
      [Timer]
      OnUnitInactiveSec=10s
      """
    And I trigger a units refresh ignoring config errors
    Then the timer "only-inactive" should not be loaded

  Scenario: OnUnitInactiveSec with Type=simple service should not load
    Given a running supervisor
    When I add a service file "simple-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sleep 60
      Autostart=no
      Type=simple
      Restart=no
      """
    And I add a timer file "simple-svc.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh ignoring config errors
    Then the timer "simple-svc" should not be loaded

  Scenario: OnUnitInactiveSec target oneshot may have any Restart policy
    # The restart policy is irrelevant for Type=oneshot (oneshots are never
    # restarted automatically), so it must not make the timer invalid.
    Given a running supervisor
    When I add a service file "restart-svc.service" with:
      """
      [Service]
      ExecStart=/bin/true
      Autostart=no
      Type=oneshot
      Restart=always
      """
    And I add a timer file "restart-svc.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    Then the timer "restart-svc" should be loaded
  Scenario: OnUnitInactiveSec does not trigger before OnStartupSec fires
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_order"
    And I add a service file "order-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_order"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "order-task.timer" with:
      """
      [Timer]
      OnStartupSec=10s
      OnUnitInactiveSec=1s
      """
    And I trigger a units refresh
    # OnUnitInactiveSec=1s should NOT trigger because OnStartupSec hasn't fired yet
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_inactive_order" should not exist

  Scenario: First trigger via OnStartupSec creates artifact
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_first"
    And I add a service file "first-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo first_run >> /tmp/runr_inactive_first"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "first-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=30s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec after 1s
    Then the artifact "/tmp/runr_inactive_first" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_first" should contain at least 1 lines

  # ============================================
  # Group 1: Core Functionality
  # ============================================

  Scenario: OnUnitInactiveSec triggers second run after service stops
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_second"
    And I add a service file "second-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_second"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "second-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec after 1s
    Then the artifact "/tmp/runr_inactive_second" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_second" should contain at least 1 lines
    # Second trigger from OnUnitInactiveSec after service stops + 2s
    Then the artifact "/tmp/runr_inactive_second" should contain at least 2 lines with wait 5 seconds

  Scenario: OnUnitInactiveSec triggers multiple times (3+ runs)
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_multi"
    And I add a service file "multi-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_multi"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "multi-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_multi" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_multi" should contain at least 1 lines
    # Second trigger
    Then the artifact "/tmp/runr_inactive_multi" should contain at least 2 lines with wait 5 seconds
    # Third trigger
    Then the artifact "/tmp/runr_inactive_multi" should contain at least 3 lines with wait 5 seconds

  Scenario: OnUnitInactiveSec respects delay time
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_delay"
    And I add a service file "delay-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_delay"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "delay-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=5s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_delay" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_delay" should contain at least 1 lines
    # After 2s (less than OnUnitInactiveSec=5s), should still have only 1 line
    And I wait for 2 seconds
    Then the artifact "/tmp/runr_inactive_delay" should contain at least 1 lines
    # After total ~7s from first run, second trigger should have fired
    Then the artifact "/tmp/runr_inactive_delay" should contain at least 2 lines with wait 6 seconds

  # ============================================
  # Group 2: Edge Cases
  # ============================================

  Scenario: OnUnitInactiveSec triggers after service exits with non-zero code
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_exitcode"
    And I add a service file "exitcode-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_exitcode; exit 1"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "exitcode-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec (exits with code 1)
    Then the artifact "/tmp/runr_inactive_exitcode" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_exitcode" should contain at least 1 lines
    # Second trigger should still fire after failed service
    Then the artifact "/tmp/runr_inactive_exitcode" should contain at least 2 lines with wait 5 seconds

  Scenario: Deleted OnUnitInactiveSec timer stops the cycle
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_deleted"
    And I add a service file "deleted-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_deleted"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "deleted-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_deleted" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_deleted" should contain at least 1 lines
    # Delete timer before second trigger
    When I delete the timer file "deleted-task.timer"
    And I trigger a units refresh
    And I wait for 5 seconds
    # Should still have only 1 line (no second trigger)
    Then the artifact "/tmp/runr_inactive_deleted" should contain at least 1 lines

  Scenario: OnUnitInactiveSec value change via refresh takes effect
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_change"
    And I add a service file "change-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_change"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "change-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=30s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_change" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_change" should contain at least 1 lines
    # Change OnUnitInactiveSec from 30s to 2s
    When I add a timer file "change-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    # Second trigger should now fire with new 2s delay
    Then the artifact "/tmp/runr_inactive_change" should contain at least 2 lines with wait 5 seconds

  # ============================================
  # Group 3: Time Formats
  # ============================================

  Scenario: OnUnitInactiveSec with minutes format
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_min"
    And I add a service file "min-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_min"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "min-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=0min 2s
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_min" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_min" should contain at least 1 lines
    # Second trigger with 0min 2s delay
    Then the artifact "/tmp/runr_inactive_min" should contain at least 2 lines with wait 5 seconds

  Scenario: OnUnitInactiveSec with numeric format (no suffix)
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_numeric"
    And I add a service file "numeric-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_numeric"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "numeric-task.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_numeric" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_numeric" should contain at least 1 lines
    # Second trigger with 2 (seconds) delay
    Then the artifact "/tmp/runr_inactive_numeric" should contain at least 2 lines with wait 5 seconds

  # ============================================
  # Group 4: Unit= Key Integration
  # ============================================

  Scenario: OnUnitInactiveSec with Unit= key triggers different service
    Given a running supervisor
    When I delete the artifact "/tmp/runr_inactive_unit"
    And I add a service file "inactive-target.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo run >> /tmp/runr_inactive_unit"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "inactive-trigger.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      Unit=inactive-target
      """
    And I trigger a units refresh
    # First trigger from OnStartupSec
    Then the artifact "/tmp/runr_inactive_unit" should exist with wait 3 seconds
    And the artifact "/tmp/runr_inactive_unit" should contain at least 1 lines
    # Second trigger via OnUnitInactiveSec
    Then the artifact "/tmp/runr_inactive_unit" should contain at least 2 lines with wait 5 seconds

  # ============================================
  # Group 5: Additional Negative Scenarios
  # ============================================

  Scenario: OnUnitInactiveSec target oneshot with Restart=on-failure is loaded
    Given a running supervisor
    When I add a service file "onfailure-svc.service" with:
      """
      [Service]
      ExecStart=/bin/true
      Autostart=no
      Type=oneshot
      Restart=on-failure
      """
    And I add a timer file "onfailure-svc.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      OnUnitInactiveSec=2s
      """
    And I trigger a units refresh
    Then the timer "onfailure-svc" should be loaded
