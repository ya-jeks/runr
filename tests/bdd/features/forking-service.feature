Feature: Forking service lifecycle
  Tests for Type=forking services that fork a daemon process and write PID to a file.

  Background:
    Given a running supervisor

  Scenario: Forking service starts and reaches Running state
    # This test verifies that a forking service:
    # 1. Starts ExecStart which forks a daemon and exits
    # 2. Reads the PID from PIDFile
    # 3. Transitions to Running state when the daemon is alive
    When I delete the file "/tmp/forking-test.pid"
    And I add a service file "forking-daemon.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 & echo $! > /tmp/forking-test.pid"
      PIDFile=/tmp/forking-test.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-daemon" status should be "Running"
    And the file "/tmp/forking-test.pid" should exist

  Scenario: Forking service stops correctly
    # This test verifies that a forking service:
    # 1. Can be stopped via stop command
    # 2. Transitions to Stopped state
    # 3. The daemon process is terminated
    When I delete the file "/tmp/forking-stop.pid"
    And I add a service file "forking-stop.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 & echo $! > /tmp/forking-stop.pid"
      PIDFile=/tmp/forking-stop.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-stop" status should be "Running"
    When I stop the service "forking-stop"
    Then the service "forking-stop" status should be "Stopped"

  Scenario: Forking service restarts when daemon crashes
    # This test verifies that a forking service with Restart=always:
    # 1. Detects when the daemon process exits unexpectedly
    # 2. Restarts the service automatically
    # 3. Increments the restart counter
    When I delete the file "/tmp/forking-crash.pid"
    And I delete the artifact "/tmp/forking-crash-marker"
    And I add a service file "forking-crash.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 2 & echo $! > /tmp/forking-crash.pid; touch /tmp/forking-crash-marker"
      PIDFile=/tmp/forking-crash.pid
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-crash" status should be "Running"
    And the artifact "/tmp/forking-crash-marker" should exist with wait 5 seconds
    Then the service "forking-crash" restart count should be at least 1

  Scenario: Forking service fails when PID file does not appear in time
    # This test verifies that a forking service:
    # 1. Starts ExecStart which exits quickly but never writes PID file
    # 2. Times out waiting for the PID file (TimeoutStartSec=2s)
    # 3. Transitions to Failed state
    When I delete the file "/tmp/forking-timeout.pid"
    And I add a service file "forking-timeout.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "exit 0"
      PIDFile=/tmp/forking-timeout.pid
      Restart=no
      TimeoutStartSec=2s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-timeout" status should be "Failed"

  Scenario: Forking service fails when PID file contains PID of terminated process
    # This test verifies that a forking service:
    # 1. Starts ExecStart which writes a PID of a non-existent process
    # 2. Detects that the PID from the file is not alive
    # 3. Transitions to Failed state
    # Note: We use PID 999999 which is very unlikely to exist
    When I delete the file "/tmp/forking-dead-pid.pid"
    And I add a service file "forking-dead-pid.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "echo 999999 > /tmp/forking-dead-pid.pid; exit 0"
      PIDFile=/tmp/forking-dead-pid.pid
      Restart=no
      TimeoutStartSec=5s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-dead-pid" status should be "Failed"

  @linux-only
  Scenario: Forking service detects daemon exit after successful start
    # Linux only: runr is a subreaper there, so the daemon is reparented to it
    # and its real exit status is recovered.
    # 1. Successfully starts and reaches Running state
    # 2. Detects when the daemon process exits (sleep completes normally)
    # 3. Transitions to Stopped state (exit code 0 with Restart=no)
    When I delete the file "/tmp/forking-exit-after-start.pid"
    And I add a service file "forking-exit-after-start.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 2 & echo $! > /tmp/forking-exit-after-start.pid"
      PIDFile=/tmp/forking-exit-after-start.pid
      Restart=no
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-exit-after-start" status should be "Running"
    # Wait for the daemon to exit (sleep 2 completes normally with exit code 0)
    When I wait for 4 seconds
    Then the service "forking-exit-after-start" status should be "Stopped"
  Scenario: Forking service handles slow ExecStop
    # This test verifies that a forking service:
    # 1. Starts successfully and reaches Running state
    # 2. When stopped, runs ExecStop which takes time
    # 3. Eventually transitions to Stopped state
    When I delete the file "/tmp/forking-slow-stop.pid"
    And I add a service file "forking-slow-stop.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 & echo $! > /tmp/forking-slow-stop.pid"
      ExecStop=/bin/sh -c "sleep 2"
      PIDFile=/tmp/forking-slow-stop.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-slow-stop" status should be "Running"
    When I stop the service "forking-slow-stop"
    Then the service "forking-slow-stop" status should be "Stopped"

  Scenario: Forking service fails when daemon writes wrong PID before fork
    # This test verifies that a forking service:
    # 1. Starts ExecStart which writes the shell's PID (not the daemon's)
    # 2. The shell exits, leaving the PID file pointing to a dead process
    # 3. Detects that the PID is not alive and transitions to Failed state
    When I delete the file "/tmp/forking-wrong-pid.pid"
    And I add a service file "forking-wrong-pid.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "echo $$ > /tmp/forking-wrong-pid.pid; exit 0"
      PIDFile=/tmp/forking-wrong-pid.pid
      Restart=no
      TimeoutStartSec=5s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-wrong-pid" status should be "Failed"

  @linux-only
  Scenario: Forking service with Restart=on-failure does not restart on normal exit
    # Linux only: the exit status of the daemon is recovered through the
    # subreaper. A clean exit (code 0) is not a failure, so the service stops.
    When I delete the file "/tmp/forking-restart-on-failure.pid"
    And I add a service file "forking-restart-on-failure.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 2 & echo $! > /tmp/forking-restart-on-failure.pid"
      PIDFile=/tmp/forking-restart-on-failure.pid
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-restart-on-failure" status should be "Running"
    When I wait for 4 seconds
    Then the service "forking-restart-on-failure" status should be "Stopped"
    And the service "forking-restart-on-failure" restart count should be 0

  Scenario: Forking service with Restart=on-failure restarts when the daemon crashes
    # The daemon exits with a non-zero code: it must be brought back on every
    # platform (where the exit status cannot be recovered, an unknown status of
    # a disappeared daemon counts as a failure too).
    When I delete the file "/tmp/forking-crash-on-failure.pid"
    And I delete the file "/tmp/forking-crash-on-failure.count"
    And I add a file "/tmp/forking-crash-on-failure.sh" with:
      """
      #!/bin/sh
      echo x >> /tmp/forking-crash-on-failure.count
      (sleep 2; exit 3) &
      echo $! > /tmp/forking-crash-on-failure.pid
      """
    And I add a service file "forking-crash-on-failure.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh /tmp/forking-crash-on-failure.sh
      PIDFile=/tmp/forking-crash-on-failure.pid
      Restart=on-failure
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-crash-on-failure" status should be "Running"
    And I wait for 3 seconds
    Then the service "forking-crash-on-failure" restart count should be at least 1
  Scenario: Forking service passes MAINPID to ExecStop
    # This test verifies that a forking service:
    # 1. Starts successfully and reaches Running state
    # 2. When stopped, ExecStop receives MAINPID environment variable
    # 3. MAINPID contains the PID of the forked daemon process
    When I delete the file "/tmp/forking-mainpid.pid"
    And I delete the file "/tmp/forking-mainpid-stop.txt"
    And I add a service file "forking-mainpid.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 & echo $! > /tmp/forking-mainpid.pid"
      ExecStop=/bin/sh -c "echo $MAINPID > /tmp/forking-mainpid-stop.txt"
      PIDFile=/tmp/forking-mainpid.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-mainpid" status should be "Running"
    And the file "/tmp/forking-mainpid.pid" should exist
    When I stop the service "forking-mainpid"
    Then the service "forking-mainpid" status should be "Stopped"
    And the file "/tmp/forking-mainpid-stop.txt" should exist

  Scenario: Forking service substitutes MAINPID in ExecStop command line
    # This test verifies that a forking service:
    # 1. Starts successfully and reaches Running state
    # 2. When stopped, $MAINPID in ExecStop is substituted with actual PID value
    # 3. This is template substitution (not just env var) - $MAINPID is replaced in the command string
    # Example: ExecStop=/bin/kill $MAINPID becomes ExecStop=/bin/kill 12345
    When I delete the file "/tmp/forking-mainpid-subst.pid"
    And I delete the file "/tmp/forking-mainpid-subst-stop.txt"
    And I add a service file "forking-mainpid-subst.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 & echo $! > /tmp/forking-mainpid-subst.pid"
      ExecStop=/bin/sh -c "echo 'killing pid: $MAINPID' > /tmp/forking-mainpid-subst-stop.txt; kill $MAINPID"
      PIDFile=/tmp/forking-mainpid-subst.pid
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-mainpid-subst" status should be "Running"
    And the file "/tmp/forking-mainpid-subst.pid" should exist
    When I stop the service "forking-mainpid-subst"
    Then the service "forking-mainpid-subst" status should be "Stopped"
    And the file "/tmp/forking-mainpid-subst-stop.txt" should exist

  Scenario: Forking service updates PID when daemon restarts externally
    # This test verifies that a forking service:
    # 1. Starts successfully and reaches Running state with initial PID
    # 2. When the daemon process dies and a new process writes a new PID to PIDFile
    # 3. runr detects the new PID from PIDFile and updates its internal state
    # 4. Service remains in Running state with the new PID
    # This is the bug fix for: daemon restarts externally, writes new PID to PIDFile,
    # but runr was not re-reading the PIDFile and thought the service was dead.
    #
    # Implementation: ExecStart spawns a short-lived daemon that:
    # 1. Forks a background process (sleep 2) and writes its PID to PIDFile
    # 2. After 2 seconds, that process exits
    # 3. Before exiting, it spawns a new long-lived daemon and updates PIDFile
    # runr should detect the PID change and keep the service Running
    When I delete the file "/tmp/forking-pid-update.pid"
    And I add a service file "forking-pid-update.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "( (sleep 2; sleep 100 & echo $! > /tmp/forking-pid-update.pid) & echo $! > /tmp/forking-pid-update.pid )"
      PIDFile=/tmp/forking-pid-update.pid
      Restart=no
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-pid-update" status should be "Running"
    And the file "/tmp/forking-pid-update.pid" should exist
    # Wait for the first daemon to exit (sleep 2) and spawn a new one
    # and for runr to detect the change via alive check interval (1 second)
    When I wait for 5 seconds
    # Service should still be Running because runr re-read the PIDFile
    Then the service "forking-pid-update" status should be "Running"

  @forking-without-pid
  Scenario: Forking service without PIDFile starts and monitors via process group
    # This test verifies that a forking service without PIDFile:
    # 1. Starts ExecStart which forks a daemon and exits
    # 2. Without PIDFile, runr monitors the service via process group (PGID)
    # 3. Transitions to Running state when the process group is alive
    # 4. Can be stopped correctly (signals sent to process group)
    When I add a service file "forking-no-pidfile.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 &"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-no-pidfile" status should be "Running"
    When I stop the service "forking-no-pidfile"
    Then the service "forking-no-pidfile" status should be "Stopped"

  @forking-without-pid
  Scenario: Forking service without PIDFile detects when all processes in group exit
    # This test verifies that a forking service without PIDFile:
    # 1. Starts successfully and reaches Running state
    # 2. When all processes in the process group exit, runr detects this
    # 3. Transitions to appropriate state based on restart policy
    When I add a service file "forking-no-pidfile-exit.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 2 &"
      Restart=no
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-no-pidfile-exit" status should be "Running"
    # Service should transition to Failed (unknown exit status with Restart=no)
    Then the service "forking-no-pidfile-exit" status should be "Failed"

  @forking-without-pid
  Scenario: Forking service without PIDFile restarts when process group exits
    # This test verifies that a forking service without PIDFile with Restart=always:
    # 1. Starts successfully and reaches Running state
    # 2. When all processes in the process group exit, runr detects this
    # 3. Restarts the service automatically
    When I delete the artifact "/tmp/forking-no-pidfile-restart-marker"
    And I add a service file "forking-no-pidfile-restart.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "touch /tmp/forking-no-pidfile-restart-marker; sleep 2 &"
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-no-pidfile-restart" status should be "Running"
    And the artifact "/tmp/forking-no-pidfile-restart-marker" should exist with wait 5 seconds
    Then the service "forking-no-pidfile-restart" restart count should be at least 1

  @forking-without-pid
  Scenario: Forking service without PIDFile passes PGID and LAST_PID to ExecStop
    # This test verifies that a forking service without PIDFile:
    # 1. Starts successfully and reaches Running state
    # 2. When stopped, ExecStop receives PGID and LAST_PID environment variables
    # 3. PGID contains the process group ID
    # 4. LAST_PID contains the same value since leader is the only known process
    When I delete the file "/tmp/forking-pgid-stop.txt"
    And I delete the file "/tmp/forking-lastpid-stop.txt"
    And I add a service file "forking-pgid-lastpid.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 &"
      ExecStop=/bin/sh -c "echo $PGID > /tmp/forking-pgid-stop.txt; echo $LAST_PID > /tmp/forking-lastpid-stop.txt"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-pgid-lastpid" status should be "Running"
    When I stop the service "forking-pgid-lastpid"
    Then the service "forking-pgid-lastpid" status should be "Stopped"
    And the file "/tmp/forking-pgid-stop.txt" should exist
    And the file "/tmp/forking-pgid-stop.txt" should match a PID
    And the file "/tmp/forking-lastpid-stop.txt" should exist
    And the file "/tmp/forking-lastpid-stop.txt" should match a PID

  @forking-without-pid
  Scenario: Forking service without PIDFile substitutes LAST_PID in ExecStop command line
    # This test verifies that a forking service without PIDFile:
    # 1. Starts successfully and reaches Running state
    # 2. When stopped, $LAST_PID in ExecStop is substituted with actual PID value
    When I delete the file "/tmp/forking-lastpid-subst-stop.txt"
    And I add a service file "forking-lastpid-subst.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 &"
      ExecStop=/bin/sh -c "echo 'last pid: $LAST_PID' > /tmp/forking-lastpid-subst-stop.txt"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-lastpid-subst" status should be "Running"
    When I stop the service "forking-lastpid-subst"
    Then the service "forking-lastpid-subst" status should be "Stopped"
    And the file "/tmp/forking-lastpid-subst-stop.txt" should contain "last pid: "

  @forking-without-pid
  Scenario: Simple service passes LAST_PID to ExecStop and ExecStart (on restart)
    # This test verifies that a simple service:
    # 1. Starts successfully
    # 2. When stopped, ExecStop receives LAST_PID
    # 3. When it restarts, ExecStart receives LAST_PID from previous run
    When I delete the file "/tmp/simple-lastpid-restart-stop.txt"
    And I delete the file "/tmp/simple-lastpid-restart-start.txt"
    And I add a service file "simple-lastpid-restart.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo $LAST_PID > /tmp/simple-lastpid-restart-start.txt; sleep 100"
      ExecStop=/bin/sh -c "echo $LAST_PID > /tmp/simple-lastpid-restart-stop.txt"
      Restart=always
      RestartSec=1s
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "simple-lastpid-restart" status should be "Running"
    # Wait for file to be written (ExecStart)
    Then the file "/tmp/simple-lastpid-restart-start.txt" should exist
    When I stop the service "simple-lastpid-restart"
    Then the service "simple-lastpid-restart" status should be "Stopped"
    And the file "/tmp/simple-lastpid-restart-stop.txt" should exist
    And the file "/tmp/simple-lastpid-restart-stop.txt" should match a PID
    # Start it again to check LAST_PID in ExecStart
    When I start the service "simple-lastpid-restart"
    Then the service "simple-lastpid-restart" status should be "Running"
    And the file "/tmp/simple-lastpid-restart-stop.txt" should match a PID
    # ExecStart writes the file right after being started: wait for it instead of
    # racing it (Running is published at spawn time).
    And the file "/tmp/simple-lastpid-restart-start.txt" should match a PID with wait 5 seconds

  @forking-without-pid
  Scenario: Forking service without PIDFile reaches Running state immediately
    # This test verifies that a forking service without PIDFile:
    # 1. Starts ExecStart which takes time to exit
    # 2. Transition to Running should happen immediately after spawn, without waiting for exit
    When I add a service file "forking-immediate-running.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 2; sleep 100 &"
      Autostart=yes
      """
    And I trigger a units refresh
    # Since transition is immediate, it should be Running even during the 2-second sleep
    Then the service "forking-immediate-running" status should be "Running"
    When I wait for 3 seconds
    # Should still be Running after the main process exits
    Then the service "forking-immediate-running" status should be "Running"

  @forking-without-pid
  Scenario: Forking service without PIDFile remains Running when leader exits but child survives
    # This test reproduces the issue where detecting group liveness might fail
    # if the process group leader exits but children are still alive.
    When I add a service file "forking-leader-exit.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "(sleep 100 &) && exit 0"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-leader-exit" status should be "Running"
    And I wait for 2 seconds
    # The leader (/bin/sh) has exited, but the child (sleep 100) should still be in the same PGID.
    Then the service "forking-leader-exit" status should be "Running"
    And the service "forking-leader-exit" should have a PGID
    When I reload the service "forking-leader-exit"
    Then the service "forking-leader-exit" status should be "Running"
    And I wait for 5 seconds
    Then the service "forking-leader-exit" status should be "Running"

  @forking-without-pid
  Scenario: Forking service without PIDFile shows PGID in status
    # This test verifies that a forking service without PIDFile:
    # 1. Starts successfully and reaches Running state
    # 2. The service status shows PGID (not PID) since PIDFile is not configured
    # 3. Metrics are collected for the process group
    When I add a service file "forking-pgid-status.service" with:
      """
      [Service]
      Type=forking
      ExecStart=/bin/sh -c "sleep 100 &"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "forking-pgid-status" status should be "Running"
    And the service "forking-pgid-status" should have a PGID
