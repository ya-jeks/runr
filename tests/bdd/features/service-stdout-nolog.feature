Feature: Service output without log management

  Without a [Log] section nothing reads the pipes of a service. A service (or an
  ExecStartPre hook) that writes more than the pipe buffer holds used to block
  in write(2) forever while runr showed it as Running.

  Scenario: Service without [Log] keeps running after writing a lot to stdout
    Given a running supervisor
    When I delete the artifact "/tmp/nolog-done"
    And I add a service file "nolog.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "yes | head -c 300000; touch /tmp/nolog-done; sleep 120"
      Restart=no
      """
    And I trigger a units refresh
    Then the artifact "/tmp/nolog-done" should exist with wait 5 seconds
    And the service "nolog" status should be "Running"

  Scenario: Chatty ExecStartPre does not block the start
    Given a running supervisor
    When I delete the artifact "/tmp/nolog-pre-done"
    And I add a service file "nolog-pre.service" with:
      """
      [Service]
      ExecStartPre=/bin/sh -c "yes | head -c 300000"
      ExecStart=/bin/sh -c "touch /tmp/nolog-pre-done; sleep 120"
      Restart=no
      TimeoutStartSec=3s
      """
    And I trigger a units refresh
    Then the artifact "/tmp/nolog-pre-done" should exist with wait 5 seconds
    And the service "nolog-pre" status should be "Running"
