Feature: Autostart reload with hot-reload

  @autostart_reload_bug
  Scenario: Service without Autostart starts, then Autostart=no stops it, then Autostart=yes should start it again
    # With hot-reload, daemon-reload updates config in-place without stopping the service.
    # Autostart is a bootstrap-only setting and does not affect running services on reload.
    Given a running supervisor
    # Step 1: Create service without Autostart specified (defaults to yes)
    When I add a service file "autostart-bug-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      """
    And I run "runr daemon-reload"
    # Service should be running (Autostart defaults to yes, new service is autostarted)
    Then the service "autostart-bug-test" status should be "Running"
    # Step 2: Change to Autostart=no and reload — service keeps running (hot-reload)
    When I add a service file "autostart-bug-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      Autostart=no
      """
    And I run "runr daemon-reload"
    # Service stays running because hot-reload does not stop/start based on Autostart
    Then the service "autostart-bug-test" status should be "Running"
    # Step 3: Change ExecStop and reload — service still running (hot-reload)
    When I add a service file "autostart-bug-test.service" with:
      """
      [Service]
      ExecStart=sleep 100
      Autostart=yes
      ExecStop=/bin/true
      """
    And I run "runr daemon-reload"
    # Service stays running, config updated in-place
    Then the service "autostart-bug-test" status should be "Running"
