Feature: MaxMemoryRSS enforcement
  As a supervisor
  I want to kill services that exceed their RSS memory limit
  To prevent memory exhaustion

  Scenario: Service is killed when RSS exceeds limit
    Given a running supervisor
    When I add a service file "limited.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      MaxMemoryRSS=1M
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "limited" status should be "Running"
    When I mock proc file "/{pid}/status" for service "limited" with:
      """
      Name:	sleep
      VmRSS:	2048 kB
      VmHWM:	2048 kB
      """
    Then the service "limited" restart count should be greater than 0

  Scenario: Service with Restart=halt is killed when RSS exceeds limit and halts supervisor
    Given a running supervisor
    When I add a service file "helper.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      Restart=always
      Autostart=yes
      """
    And I add a service file "halt-limited.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      MaxMemoryRSS=1M
      Restart=halt
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "helper" status should be "Running"
    And I save the PID of service "helper" as "helper_pid"
    And the service "halt-limited" status should be "Running"
    When I mock proc file "/{pid}/status" for service "halt-limited" with:
      """
      Name:	sleep
      VmRSS:	2048 kB
      VmHWM:	2048 kB
      """
    And I wait for 3 seconds
    Then the supervisor process should not be alive
    And the process with PID "helper_pid" should not be alive
