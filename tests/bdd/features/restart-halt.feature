Feature: Restart=halt policy behavior

  Scenario: Service with Restart=halt crashes and triggers system halt
    Given a running supervisor
    When I add a service file "helper-clean.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      Restart=always
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "helper-clean" status should be "Running"
    And I save the PID of service "helper-clean" as "helper_pid"
    When I add a service file "halt-crash.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 0.5 && exit 1"
      Restart=halt
      Autostart=yes
      """
    And I trigger a units refresh
    And I wait for 2 seconds
    Then the supervisor process should not be alive
    And the process with PID "helper_pid" should not be alive

  Scenario: Service with Restart=halt exits cleanly without triggering halt
    Given a running supervisor
    When I add a service file "helper-clean.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      Restart=always
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "helper-clean" status should be "Running"
    When I add a service file "halt-clean.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 2 ; exit 0"
      Restart=halt
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "halt-clean" status should be "Running"
    And the service "helper-clean" status should be "Running"

  Scenario: Manual restart of service with Restart=halt does not trigger halt
    Given a running supervisor
    When I add a service file "helper-clean.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      Restart=always
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "helper-clean" status should be "Running"
    When I add a service file "halt-restart.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "while true; do sleep 1; done"
      Restart=halt
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "halt-restart" status should be "Running"
    When I restart the service "halt-restart"
    Then the service "halt-restart" status should be "Running"
    And the service "helper-clean" status should be "Running"
