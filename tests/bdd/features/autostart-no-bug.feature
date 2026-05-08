Feature: Service with Autostart=no should not start on daemon-reload

  @autostart_no_bug
  Scenario: New service with Autostart=no should NOT start automatically on daemon-reload
    # Bug: user creates a service with Autostart=no, runs daemon-reload,
    # and the service starts automatically even though it should not
    Given a running supervisor
    # Create service with explicit Autostart=no
    When I add a service file "whoami-test.service" with:
      """
      [Service]
      Type=oneshot
      ExecStart=/bin/sh -c "sleep 100"
      Restart=no
      Autostart=no
      """
    And I run "runr daemon-reload"
    # Service should NOT be running (Autostart=no)
    Then the service "whoami-test" status should be "Stopped"
