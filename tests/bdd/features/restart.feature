Feature: Restart policy behavior

  Scenario: Service with Restart=no creates artifact and fails
    Given a running supervisor
    When I add a service file "restart-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/restart-artifact && exit 1"
      Restart=no
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the artifact "/tmp/restart-artifact" should exist with wait 5 seconds
    Then the service "restart-test" status should be "Failed"
    And the service "restart-test" restart count should be 0

  Scenario: Service with Restart=always restarts on failure
    Given a running supervisor
    When I add a service file "restart-always.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 1 && exit 1"
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "restart-always" status should be "Running"
    Then the service "restart-always" restart count should be at least 1

  Scenario: Service with unknown binary fails
    Given a running supervisor
    When I add a service file "failed-start.service" with:
      """
      [Service]
      ExecStart=/non/existent/binary
      Restart=no
      """
    And I trigger a units refresh
    Then the service "failed-start" status should be "Failed"

  Scenario: Service with Restart=on-failure restarts when exiting with error
    Given a running supervisor
    When I add a service file "restart-on-failure-err.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 1 && exit 1"
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "restart-on-failure-err" status should be "Running"
    Then the service "restart-on-failure-err" restart count should be at least 1

  Scenario: Service with Restart=on-failure does not restart when exiting successfully
    Given a running supervisor
    When I add a service file "restart-on-failure-ok.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "exit 0"
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "restart-on-failure-ok" status should be "Stopped"
    And the service "restart-on-failure-ok" restart count should be 0

  Scenario: Service with Restart=on-failure restarts when killed by SIGSEGV
    Given a running supervisor
    When I delete the artifact "/tmp/segv-artifact"
    And I add a service file "restart-on-failure-segv.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "touch /tmp/segv-artifact; kill -11 $$"
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the artifact "/tmp/segv-artifact" should exist with wait 5 seconds
    When I wait for 2 seconds
    And I delete the artifact "/tmp/segv-artifact"
    Then the artifact "/tmp/segv-artifact" should exist with wait 5 seconds
    And the service "restart-on-failure-segv" restart count should be at least 1

  Scenario: Service with Restart=on-failure does not restart when killed by SIGTERM
    Given a running supervisor
    When I add a service file "restart-on-failure-term.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 1; kill -15 $$"
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "restart-on-failure-term" status should be "Failed"
    And the service "restart-on-failure-term" restart count should be 0

  Scenario: Stop on a failed service keeps it stopped
    # The start keeps failing (binary does not exist): with Restart=always the
    # service is retried after RestartSec. A stop has to stick.
    Given a running supervisor
    When I add a service file "failed-stop.service" with:
      """
      [Service]
      ExecStart=/non/existent/binary
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "failed-stop" restart count should be at least 1
    When I stop the service "failed-stop"
    Then the service "failed-stop" status should be "Stopped"
    And I wait for 4 seconds
    Then the service "failed-stop" status should be "Stopped"
