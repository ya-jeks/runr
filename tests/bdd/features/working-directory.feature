@pid1-only
Feature: WorkingDirectory in Service
  Check that services with WorkingDirectory directive run in the specified directory.

  @working_directory
  Scenario: Service with WorkingDirectory=~ expands to user home directory
    # Test that WorkingDirectory=~ is expanded to the specified user's home directory
    # This is the fix for "Invalid argument (os error 22)" when using ~ with User
    Given a running supervisor
    When I delete the file "/tmp/runr-wd-tilde-test.log"
    And I add a service file "wd-tilde-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PWD_VALUE=$(pwd) > /tmp/runr-wd-tilde-test.log; sleep 100"
      Autostart=yes
      WorkingDirectory=~
      User=postgres
      """
    And I trigger a units refresh
    Then the service "wd-tilde-test" status should be "Running"
    And the log file "/tmp/runr-wd-tilde-test.log" should contain "PWD_VALUE=/var/lib/postgres"

  @working_directory
  Scenario: Service with WorkingDirectory runs in specified directory
    # Test that when WorkingDirectory is specified, the service runs in that directory
    Given a running supervisor
    When I delete the file "/tmp/runr-wd-test.log"
    And I add a service file "wd-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PWD_VALUE=$(pwd) > /tmp/runr-wd-test.log; sleep 100"
      Autostart=yes
      WorkingDirectory=/tmp
      """
    And I trigger a units refresh
    Then the service "wd-test" status should be "Running"
    And the log file "/tmp/runr-wd-test.log" should contain "PWD_VALUE=/tmp"

  @working_directory
  Scenario: Service with WorkingDirectory and User runs in specified directory
    # Test that WorkingDirectory works correctly together with User directive
    # The directory must be accessible by the specified user
    Given a running supervisor
    When I delete the file "/tmp/runr-wd-user-test.log"
    And I add a service file "wd-user-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PWD_VALUE=$(pwd) HOME_VALUE=$HOME > /tmp/runr-wd-user-test.log; sleep 100"
      Autostart=yes
      WorkingDirectory=/tmp
      User=postgres
      """
    And I trigger a units refresh
    Then the service "wd-user-test" status should be "Running"
    And the log file "/tmp/runr-wd-user-test.log" should contain "PWD_VALUE=/tmp"
    And the log file "/tmp/runr-wd-user-test.log" should contain "HOME_VALUE=/var/lib/postgres"

  @working_directory
  Scenario: Service without WorkingDirectory runs in root directory
    # Test that services without WorkingDirectory directive run in root directory (/)
    Given a running supervisor
    When I delete the file "/tmp/runr-no-wd-test.log"
    And I add a service file "no-wd-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PWD_VALUE=$(pwd) > /tmp/runr-no-wd-test.log; sleep 100"
      Autostart=yes
      """
    And I trigger a units refresh
    Then the service "no-wd-test" status should be "Running"
    And the log file "/tmp/runr-no-wd-test.log" should contain "PWD_VALUE=/"

  @working_directory
  Scenario: Service with WorkingDirectory set to user home directory
    # Test that WorkingDirectory can be set to user's home directory
    Given a running supervisor
    When I delete the file "/tmp/runr-wd-home-test.log"
    And I add a service file "wd-home-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PWD_VALUE=$(pwd) > /tmp/runr-wd-home-test.log; sleep 100"
      Autostart=yes
      WorkingDirectory=/var/lib/postgres
      User=postgres
      """
    And I trigger a units refresh
    Then the service "wd-home-test" status should be "Running"
    And the log file "/tmp/runr-wd-home-test.log" should contain "PWD_VALUE=/var/lib/postgres"
