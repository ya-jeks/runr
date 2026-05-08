Feature: Bootstrap from pre-prepared units

  Scenario: Service with autostart=off should not be started
    Given an unstarted supervisor
    When I add a pre-prepared service file "manual.service" with:
      """
      [Service]
      ExecStart=sleep 100
      Autostart=no
      """
    And I start the pre-prepared supervisor
    Then the service "manual" status should be "Stopped"

  Scenario: Service with autostart=on should be started
    Given an unstarted supervisor
    When I add a pre-prepared service file "auto.service" with:
      """
      [Service]
      ExecStart=sleep 100
      Autostart=yes
      """
    And I start the pre-prepared supervisor
    Then the service "auto" status should be "Running"

  Scenario: Timer should be started and create artifact
    Given an unstarted supervisor
    When I add a pre-prepared service file "task.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/bootstrap-artifact"
      """
    And I add a pre-prepared timer file "task.timer" with:
      """
      [Timer]
      OnCalendar=*:*:0/1
      """
    And I delete the artifact "/tmp/bootstrap-artifact"
    And I start the pre-prepared supervisor
    Then the timer "task" status should be "Started"
    And the artifact "/tmp/bootstrap-artifact" should exist with wait 3 seconds
