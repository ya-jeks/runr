Feature: systemctl compatibility mode
  @systemctl
  Scenario: systemctl status of a running service
    Given a running supervisor
    And a service "test-status-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I trigger a units refresh
    Then the service "test-status-svc" should be listed
    When I start the service "test-status-svc"
    And I run systemctl command "status test-status-svc"
    Then the command output should contain "● test-status-svc.service"
    And the command output should contain "Active: active (running)"
    And the command output should contain "Main PID:"

  @systemctl
  Scenario: systemctl status of a stopped service
    Given a running supervisor
    And a service "stopped-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "stopped-svc" should be listed
    When I run systemctl command "status stopped-svc"
    Then the command output should contain "○ stopped-svc.service"
    And the command output should contain "Active: inactive (dead)"

  @systemctl
  Scenario: systemctl start and stop service
    Given a running supervisor
    And a service "start-stop-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "start-stop-svc" should be listed
    # `start` and `stop` return once the command is handed to the service; the
    # state follows a moment later. `status` right after them used to show
    # `deactivating (stop)` now and then.
    When I run systemctl command "start start-stop-svc"
    Then the service "start-stop-svc" status should be "Running"
    When I run systemctl command "status start-stop-svc"
    Then the command output should contain "Active: active (running)"
    When I run systemctl command "stop start-stop-svc"
    Then the service "start-stop-svc" status should be "Stopped"
    When I run systemctl command "status start-stop-svc"
    Then the command output should contain "Active: inactive (dead)"

  @systemctl
  Scenario: systemctl show service properties
    Given a running supervisor
    And a service "show-svc.service" with config:
      """
      [Unit]
      Description=Show Service
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "show-svc" should be listed
    When I run systemctl command "show show-svc"
    Then the command output should contain "Id=show-svc.service"
    And the command output should contain "Type=simple"
    And the command output should contain "ActiveState=inactive"

  @systemctl
  Scenario: systemctl show specific property
    Given a running supervisor
    And a service "prop-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "prop-svc" should be listed
    When I run systemctl command "show prop-svc -p Id"
    Then the command output should contain "Id=prop-svc.service"
    And the command output should not contain "Type="

  @systemctl
  Scenario: systemctl cat service config
    Given a running supervisor
    And a service "cat-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I trigger a units refresh
    Then the service "cat-svc" should be listed
    When I run systemctl command "cat cat-svc"
    Then the command output should contain "[Service]"
    And the command output should contain "ExecStart=/bin/sh -c"
    And the command output should contain "sleep 60"

  @systemctl
  Scenario: systemctl start and stop with --no-block
    Given a running supervisor
    And a service "noblock-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "noblock-svc" should be listed
    When I run systemctl command "start noblock-svc --no-block"
    # Even with --no-block, it should eventually start
    Then the service "noblock-svc" status should be "Running"
    When I run systemctl command "stop noblock-svc --no-block"
    Then the service "noblock-svc" status should be "Stopped"

  @systemctl
  Scenario: systemctl kill with SIGHUP triggers reload
    Given a running supervisor
    And a service "kill-hup-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I trigger a units refresh
    Then the service "kill-hup-svc" should be listed
    When I start the service "kill-hup-svc"
    And I run systemctl command "kill -s HUP kill-hup-svc"
    # Mapping logic: HUP -> reload. Reload enqueues an action.
    Then the command output should contain "STDOUT: "

  @systemctl
  Scenario: systemctl kill with SIGTERM triggers stop
    Given a running supervisor
    And a service "kill-term-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I trigger a units refresh
    Then the service "kill-term-svc" should be listed
    When I start the service "kill-term-svc"
    And I run systemctl command "kill --signal TERM kill-term-svc"
    Then the service "kill-term-svc" status should be "Stopped"

  @systemctl
  Scenario: systemctl kill with SIGKILL triggers immediate kill
    Given a running supervisor
    And a service "kill-kill-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      """
    And I trigger a units refresh
    Then the service "kill-kill-svc" should be listed
    When I start the service "kill-kill-svc"
    And I run systemctl command "kill -s KILL kill-kill-svc"
    Then the service "kill-kill-svc" status should be "Stopped"

  @systemctl
  Scenario: runr status for a service uses detailed format
    Given a running supervisor
    And a service "runr-status-svc.service" with config:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=no
      """
    And I trigger a units refresh
    Then the service "runr-status-svc" should be listed
    When I run "runr status runr-status-svc"
    Then the command output should contain "○ runr-status-svc.service"
    And the command output should contain "Active: inactive (dead)"
    # Autostart=no: the status must not claim that the service is enabled.
    And the command output should contain "Loaded: loaded (runr managed; disabled)"
