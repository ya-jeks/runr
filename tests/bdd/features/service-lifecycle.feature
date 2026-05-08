Feature: Service Lifecycle Management

  Scenario: User adds a new service with autostart
    Given a running supervisor
    When I add a service file "web-server.service" with:
      """
      [Service]
      ExecStart=sleep 100
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "web-server" status should be "Running"

  Scenario: User adds a one-shot service without autostart
    Given a running supervisor
    When I add a service file "one-shot.service" with:
      """
      [Service]
      ExecStart=echo "done"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "one-shot" should be listed
    And the service "one-shot" status should be "Stopped"

  Scenario: User removes a service by deleting its file
    Given a running supervisor with a service "legacy-app"
    When I delete the service file "legacy-app.service"
    And I trigger a units refresh
    Then the service "legacy-app" should not be listed

  Scenario: Service update and restart changes behavior
    Given a running supervisor
    When I delete the file "/tmp/artifact1"
    And I delete the file "/tmp/artifact2"
    And I add a service file "artifact-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/artifact1; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "artifact-svc" status should be "Running"
    And the file "/tmp/artifact1" should exist
    When I add a service file "artifact-svc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/artifact2; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    And I restart the service "artifact-svc"
    Then the service "artifact-svc" status should be "Running"
    And the file "/tmp/artifact2" should exist
