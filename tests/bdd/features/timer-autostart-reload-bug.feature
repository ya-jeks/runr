Feature: Timer autostart reload bug

  @timer_autostart_reload_bug
  Scenario: Timer with Autostart=yes should start after daemon-reload when changed from Autostart=no
    # Bug: when we change Autostart from no to yes via daemon-reload, timer does not start
    # This is analogous to the service autostart bug that was fixed
    Given a running supervisor
    When I delete the artifact "/tmp/timer-bug-artifact"
    # Step 1: Create timer with Autostart=no
    And I add a service file "timer-bug-target.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "touch /tmp/timer-bug-artifact"
      Autostart=no
      Restart=no
      """
    And I add a timer file "timer-bug-target.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      Autostart=no
      """
    And I trigger a units refresh
    # Timer should NOT fire (Autostart=no)
    And I wait for 3 seconds
    Then the artifact "/tmp/timer-bug-artifact" should not exist
    # Step 2: Change timer to Autostart=yes (or default)
    When I add a timer file "timer-bug-target.timer" with:
      """
      [Timer]
      OnStartupSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    # Timer should fire now (Autostart=yes)
    # BUG: Timer does not start because changed timers don't check autostart
    Then the artifact "/tmp/timer-bug-artifact" should exist with wait 5 seconds

  @timer_no_start_on_reload_far_future
  Scenario: Timer should NOT start on reload if OnStartupSec is far in the future
    # When OnStartupSec is set to a time far in the future (e.g., 1 hour),
    # the timer should not trigger immediately after reload - it should wait
    # until the scheduled time arrives.
    Given an unstarted supervisor
    When I delete the artifact "/tmp/timer-far-future-artifact"
    And I add a pre-prepared service file "timer-far-future.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "touch /tmp/timer-far-future-artifact"
      Autostart=no
      Restart=no
      """
    And I add a pre-prepared timer file "timer-far-future.timer" with:
      """
      [Timer]
      OnStartupSec=1h
      """
    And I start the pre-prepared supervisor
    # Timer should NOT fire immediately (OnStartupSec=1h is far in the future)
    And I wait for 3 seconds
    Then the artifact "/tmp/timer-far-future-artifact" should not exist
    # Now trigger a reload - timer should still NOT fire
    When I trigger a units refresh
    And I wait for 3 seconds
    Then the artifact "/tmp/timer-far-future-artifact" should not exist
    # Change timer config (but keep OnStartupSec far in the future) and reload
    When I add a timer file "timer-far-future.timer" with:
      """
      [Timer]
      OnStartupSec=2h
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    # Timer should still NOT fire - OnStartupSec is still far in the future
    Then the artifact "/tmp/timer-far-future-artifact" should not exist
