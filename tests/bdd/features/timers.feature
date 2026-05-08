Feature: Timer Lifecycle Management

  Scenario: New timers should start automatically after refresh
    Given a running supervisor
    When I delete the artifact "/tmp/runr_auto_timer_artifact"
    When I add a service file "autotask.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_auto_timer_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "autotask.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_auto_timer_artifact" should exist with wait 3 seconds

  Scenario: User adds a timer and it triggers a service
    Given a running supervisor
    When I delete the artifact "/tmp/runr_timer_artifact"
    When I add a service file "task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_timer_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "task.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_timer_artifact" should exist with wait 2 seconds
    When I delete the timer file "task.timer"
    And I trigger a units refresh
    And I delete the artifact "/tmp/runr_timer_artifact"
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_timer_artifact" should not exist

  Scenario: Timer triggers a service with a different name via Unit= key
    Given a running supervisor
    When I delete the artifact "/tmp/runr_custom_timer_artifact"
    And I add a service file "target_service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_custom_timer_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "trigger.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      Unit=target_service
      """
    And I trigger a units refresh
    Then the artifact "/tmp/runr_custom_timer_artifact" should exist with wait 3 seconds

  Scenario: Timer with Autostart=off should not create artifact on daemon-reload
    Given a running supervisor
    When I delete the artifact "/tmp/runr_autostart_off_artifact"
    And I add a service file "autostart-off-task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/runr_autostart_off_artifact"
      Autostart=no
      Type=oneshot
      Restart=no
      """
    And I add a timer file "autostart-off-task.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      Autostart=off
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the artifact "/tmp/runr_autostart_off_artifact" should not exist
