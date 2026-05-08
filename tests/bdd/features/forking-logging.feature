Feature: Forking service logging
  Tests for Type=forking services logging.

  Background:
    Given a running supervisor

  @forking-logging
  Scenario: Forking service without PIDFile writes to log
    # This test verifies that a forking service without PIDFile:
    # 1. Writes to stdout/stderr
    # 2. runr collects these logs
    When I delete the artifact "/tmp/forking-no-pidfile/current.log"
    And I add a service file "forking-no-pidfile-logging.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "echo hello from execstart; /bin/sh -c 'echo hello from daemon; sleep 100' & sleep 0.1; exit 0"
      Autostart=yes

      [Log]
      Directory=/tmp/forking-no-pidfile
      """
    And I trigger a units refresh
    Then the service "forking-no-pidfile-logging" status should be "Running"
    And the artifact "/tmp/forking-no-pidfile/current.log" should exist with wait 5 seconds
    And the artifact "/tmp/forking-no-pidfile/current.log" should contain "hello from execstart"
    Then the artifact "/tmp/forking-no-pidfile/current.log" should contain "hello from daemon"
    When I stop the service "forking-no-pidfile-logging"
    Then the service "forking-no-pidfile-logging" status should be "Stopped"

  @forking-logging
  Scenario: Forking service with PIDFile writes to log
    # This test verifies that a forking service with PIDFile:
    # 1. Writes to stdout/stderr
    # 2. runr collects these logs
    When I delete the file "/tmp/forking-pidfile-logging.pid"
    And I delete the artifact "/tmp/forking-pidfile/current.log"
    And I add a service file "forking-pidfile-logging.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "echo starting forking with pidfile; (sleep 100 & echo $! > /tmp/forking-pidfile-logging.pid; echo daemon with pidfile is here); exit 0"
      PIDFile=/tmp/forking-pidfile-logging.pid
      Autostart=yes

      [Log]
      Directory=/tmp/forking-pidfile
      """
    And I trigger a units refresh
    Then the service "forking-pidfile-logging" status should be "Running"
    And the artifact "/tmp/forking-pidfile/current.log" should exist with wait 5 seconds
    And the artifact "/tmp/forking-pidfile/current.log" should contain "starting forking with pidfile"
    Then the artifact "/tmp/forking-pidfile/current.log" should contain "daemon with pidfile is here"
    When I stop the service "forking-pidfile-logging"
    Then the service "forking-pidfile-logging" status should be "Stopped"
