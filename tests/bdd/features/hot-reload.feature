Feature: Hot-reload service config (daemon-reload updates config in-place)

  Scenario: Service keeps same PID after config change
    Given a running supervisor
    When I delete the artifact "/tmp/hr-old-stop"
    And I delete the artifact "/tmp/hr-new-stop"
    And I add a service file "hr-pid-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "touch /tmp/hr-old-stop"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-pid-test" status should be "Running"
    And I save the PID of service "hr-pid-test" as "before"
    When I add a service file "hr-pid-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "touch /tmp/hr-new-stop"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-pid-test" status should be "Running"
    And the PID of service "hr-pid-test" should equal saved "before"

  Scenario: Hot-reload ExecStop takes effect on next stop
    Given a running supervisor
    When I delete the artifact "/tmp/hr-old-stop"
    And I delete the artifact "/tmp/hr-new-stop"
    And I add a service file "hr-stop-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "touch /tmp/hr-old-stop"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-stop-test" status should be "Running"
    When I add a service file "hr-stop-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecStop=/bin/sh -c "touch /tmp/hr-new-stop"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-stop-test" status should be "Running"
    When I stop the service "hr-stop-test"
    Then the artifact "/tmp/hr-new-stop" should exist with wait 5 seconds
    And the artifact "/tmp/hr-old-stop" should not exist

  Scenario: Hot-reload ExecReload takes effect on next reload
    Given a running supervisor
    When I delete the artifact "/tmp/hr-old-reload"
    And I delete the artifact "/tmp/hr-new-reload"
    And I add a service file "hr-reload-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecReload=/bin/sh -c "touch /tmp/hr-old-reload"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-reload-test" status should be "Running"
    When I add a service file "hr-reload-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      ExecReload=/bin/sh -c "touch /tmp/hr-new-reload"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-reload-test" status should be "Running"
    When I reload the service "hr-reload-test"
    Then the artifact "/tmp/hr-new-reload" should exist with wait 5 seconds
    And the artifact "/tmp/hr-old-reload" should not exist

  Scenario: Hot-reload Restart policy takes effect on next crash
    Given a running supervisor
    When I add a service file "hr-restart-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 1"
      Restart=no
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-restart-test" status should be "Failed"
    When I add a service file "hr-restart-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-restart-test" restart count should be at least 1
    And the service "hr-restart-test" status should be "Running"

  Scenario: Hot-reload ExecStart takes effect only after manual restart
    Given a running supervisor
    When I delete the artifact "/tmp/hr-artifact1"
    And I delete the artifact "/tmp/hr-artifact2"
    And I add a service file "hr-start-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/hr-artifact1; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-start-test" status should be "Running"
    And the file "/tmp/hr-artifact1" should exist
    When I add a service file "hr-start-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/hr-artifact2; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "hr-start-test" status should be "Running"
    And the file "/tmp/hr-artifact2" should not exist
    When I restart the service "hr-start-test"
    Then the service "hr-start-test" status should be "Running"
    And the file "/tmp/hr-artifact2" should exist
