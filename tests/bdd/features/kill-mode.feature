Feature: KillMode - systemd-compatible signal control on service stop

  Scenario: Default KillMode (control-group) sends SIGTERM to entire process group
    Given a running supervisor
    When I delete the artifact "/tmp/killmode-cg-main"
    And I delete the artifact "/tmp/killmode-cg-child"
    And I add a service file "killmode-cg.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'sh -c "trap \"touch /tmp/killmode-cg-child\" TERM; sleep 100" & trap "touch /tmp/killmode-cg-main; exit 0" TERM; wait'
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "killmode-cg" status should be "Running"
    # Running is reported as soon as the process is spawned: give the shell time
    # to install its trap handlers before SIGTERM arrives.
    And I wait for 1 seconds
    When I stop the service "killmode-cg"
    Then the service "killmode-cg" status should be "Stopped"
    And the artifact "/tmp/killmode-cg-main" should exist with wait 5 seconds
    And the artifact "/tmp/killmode-cg-child" should exist with wait 5 seconds

  Scenario: KillMode=process sends SIGTERM only to main process
    Given a running supervisor
    When I delete the artifact "/tmp/killmode-proc-main"
    And I delete the artifact "/tmp/killmode-proc-child"
    And I delete the artifact "/tmp/killmode-proc-child-pid"
    And I add a service file "killmode-proc.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'sh -c "trap \"touch /tmp/killmode-proc-child\" TERM; echo \$\$ > /tmp/killmode-proc-child-pid; sleep 100" & trap "touch /tmp/killmode-proc-main; exit 0" TERM; wait'
      KillMode=process
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "killmode-proc" status should be "Running"
    And the file "/tmp/killmode-proc-child-pid" should exist
    When I save the PID from artifact "/tmp/killmode-proc-child-pid" as "child"
    And I stop the service "killmode-proc"
    Then the service "killmode-proc" status should be "Stopped"
    # Main process received SIGTERM
    And the artifact "/tmp/killmode-proc-main" should exist with wait 5 seconds
    # Child process did NOT receive SIGTERM (KillMode=process)
    And the artifact "/tmp/killmode-proc-child" should not exist
    # Child process is still alive (orphaned)
    And the process with PID "child" should be alive
    # Cleanup orphan
    When I kill the process with PID "child"

  Scenario: KillMode=none skips SIGTERM, only runs ExecStop
    Given a running supervisor
    When I delete the artifact "/tmp/killmode-none-term"
    And I delete the artifact "/tmp/killmode-none-execstop"
    And I add a service file "killmode-none.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'trap "touch /tmp/killmode-none-term; exit 0" TERM; while true; do sleep 1; done'
      ExecStop=/bin/sh -c "touch /tmp/killmode-none-execstop"
      KillMode=none
      TimeoutStopSec=3
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "killmode-none" status should be "Running"
    And I wait for 1 seconds
    When I stop the service "killmode-none"
    Then the service "killmode-none" status should be "Stopped"
    # ExecStop was executed
    And the artifact "/tmp/killmode-none-execstop" should exist with wait 5 seconds
    # Main process did NOT receive SIGTERM (killed by SIGKILL safety net after timeout)
    And the artifact "/tmp/killmode-none-term" should not exist

  Scenario: KillMode=mixed sends SIGTERM to main only, SIGKILL to group on timeout
    Given a running supervisor
    When I delete the artifact "/tmp/killmode-mixed-main"
    And I delete the artifact "/tmp/killmode-mixed-child"
    And I add a service file "killmode-mixed.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c 'sh -c "trap \"touch /tmp/killmode-mixed-child\" TERM; sleep 100" & trap "touch /tmp/killmode-mixed-main" TERM; while true; do sleep 1; done'
      KillMode=mixed
      TimeoutStopSec=2
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "killmode-mixed" status should be "Running"
    And I wait for 1 seconds
    When I stop the service "killmode-mixed"
    Then the service "killmode-mixed" status should be "Stopped"
    # Main process received SIGTERM (but ignores it and continues running until SIGKILL)
    And the artifact "/tmp/killmode-mixed-main" should exist with wait 5 seconds
    # Child did NOT receive SIGTERM (only main gets it in mixed mode)
    # But child was killed by SIGKILL to entire group after timeout
    And the artifact "/tmp/killmode-mixed-child" should not exist
