@pid1-only
Feature: User HOME Environment Variable
  Check that services with User directive automatically get HOME environment variable set.

  @user_home
  Scenario: Service with User gets HOME set to user's home directory
    # Test that when User is specified, HOME is automatically set to user's home directory
    # We use User=postgres (uid=5432, home=/var/lib/postgres) and check that HOME is set correctly
    Given a running supervisor
    When I delete the file "/tmp/runr-user-home-test.log"
    And I add a service file "user-home-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo HOME_VALUE=$HOME > /tmp/runr-user-home-test.log; sleep 100"
      Autostart=yes
      User=postgres
      """
    And I trigger a units refresh
    Then the service "user-home-test" status should be "Running"
    And the log file "/tmp/runr-user-home-test.log" should contain "HOME_VALUE=/var/lib/postgres"

  @user_home
  Scenario: Service with User does not override explicit HOME from Environment
    # Test that explicit HOME in Environment takes precedence over auto-detected home
    Given a running supervisor
    When I delete the file "/tmp/runr-user-home-override.log"
    And I add a service file "user-home-override.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo HOME_VALUE=$HOME > /tmp/runr-user-home-override.log; sleep 100"
      Autostart=yes
      User=postgres
      Environment=HOME=/custom/home
      """
    And I trigger a units refresh
    Then the service "user-home-override" status should be "Running"
    And the log file "/tmp/runr-user-home-override.log" should contain "HOME_VALUE=/custom/home"

  @user_home
  Scenario: Service without User does not get HOME automatically set
    # Test that services without User directive don't get HOME modified
    # (they inherit HOME from parent process)
    Given a running supervisor
    When I delete the file "/tmp/runr-no-user-home.log"
    And I add a service file "no-user-home.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo HOME_VALUE=$HOME > /tmp/runr-no-user-home.log; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "no-user-home" status should be "Running"
    And the log file "/tmp/runr-no-user-home.log" should contain "HOME_VALUE="
