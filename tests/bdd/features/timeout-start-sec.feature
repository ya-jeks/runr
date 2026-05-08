Feature: TimeoutStartSec Implementation

  Scenario: Oneshot service is killed when it exceeds TimeoutStartSec
    Given a running supervisor
    When I delete the directory "/tmp/runr-timeout-test"
    And I add a service file "timeout-oneshot.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "echo 'STARTING'; sleep 5; echo 'DONE'"
      TimeoutStartSec=2s
      Restart=no

      [Log]
      Directory=/tmp/runr-timeout-test
      """
    And I trigger a units refresh
    And I start the service "timeout-oneshot"
    Then the service "timeout-oneshot" status should be "Failed"
    And the log file "/tmp/runr-timeout-test/current.log" should contain "STARTING"
    And the log file "/tmp/runr-timeout-test/current.log" should not contain "DONE"

  Scenario: Simple service ignores TimeoutStartSec
    Given a running supervisor
    When I delete the directory "/tmp/runr-timeout-simple"
    And I add a service file "timeout-simple.service" with:
      """
      [Service]
      Type=simple
      ExecStart=/bin/sh -c "echo 'STARTING'; sleep 5; echo 'DONE'"
      TimeoutStartSec=2s
      Autostart=yes

      [Log]
      Directory=/tmp/runr-timeout-simple
      """
    And I trigger a units refresh
    Then the service "timeout-simple" status should be "Running"
    And I wait for 3 seconds
    # It should still be running because TimeoutStartSec is ignored for Type=simple
    Then the service "timeout-simple" status should be "Running"
    And the log file "/tmp/runr-timeout-simple/current.log" should contain "STARTING"
