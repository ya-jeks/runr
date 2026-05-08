Feature: Syslog Server
  # The supervisor has a syslog server that can create a unix-socket using the listen directive.
  # Messages sent to this socket are parsed and routed to log files based on appname rules.
  #
  # Test flow:
  # 1. Create a syslog configuration file with listen path and routing rules
  # 2. Start supervisor with --syslog-conf pointing to the config
  # 3. Send syslog messages to the unix socket
  # 4. Verify that messages appear in the correct log files

  Scenario: Syslog server receives and routes messages by appname
    # Setup: Create syslog configuration with a rule for "myapp"
    Given a syslog config file with:
      """
      [server]
      listen = {syslog_socket}

      [default]
      directory = {syslog_default_dir}
      max_size = 10M
      max_count = 7
      max_age = 168h

      [myapp]
      appname = myapp
      directory = {syslog_myapp_dir}
      max_size = 10M
      max_count = 5
      max_age = 168h
      """
    And a running supervisor with syslog enabled

    # Action: Send a syslog message with appname "myapp"
    When I send a syslog message "<13>Dec 25 12:00:00 localhost myapp: Hello from myapp"

    # Verification: Check that the message appears in the myapp log directory
    Then the syslog log for "myapp" should contain "Hello from myapp"

  Scenario: Syslog server routes unknown appnames to default directory
    # Setup: Create syslog configuration with default directory only
    Given a syslog config file with:
      """
      [server]
      listen = {syslog_socket}

      [default]
      directory = {syslog_default_dir}
      max_size = 10M
      max_count = 7
      max_age = 168h
      """
    And a running supervisor with syslog enabled

    # Action: Send a syslog message with unknown appname
    When I send a syslog message "<13>Dec 25 12:00:00 localhost unknownapp: Hello from unknown"

    # Verification: Check that the message appears in the default log directory
    Then the syslog default log should contain "Hello from unknown"

  Scenario: Syslog server handles RFC3164 format messages
    # Setup: Create syslog configuration
    Given a syslog config file with:
      """
      [server]
      listen = {syslog_socket}

      [default]
      directory = {syslog_default_dir}
      max_size = 10M
      max_count = 7
      max_age = 168h

      [nginx]
      appname = nginx
      directory = {syslog_nginx_dir}
      max_size = 50M
      max_count = 10
      max_age = 720h
      """
    And a running supervisor with syslog enabled

    # Action: Send RFC3164 formatted syslog messages
    When I send a syslog message "<134>Dec 25 14:30:00 webserver nginx: GET /index.html 200"

    # Verification: Check that nginx message is routed correctly
    Then the syslog log for "nginx" should contain "GET /index.html 200"

  Scenario: Syslog server routes non-matching appname to default when rules exist
    # Setup: Create syslog configuration with specific appname rules
    # This test verifies that when rules for specific appnames exist (myapp, nginx),
    # messages with appnames that don't match any rule are routed to the default directory.
    Given a syslog config file with:
      """
      [server]
      listen = {syslog_socket}

      [default]
      directory = {syslog_default_dir}
      max_size = 10M
      max_count = 7
      max_age = 168h

      [myapp]
      appname = myapp
      directory = {syslog_myapp_dir}
      max_size = 10M
      max_count = 5
      max_age = 168h

      [nginx]
      appname = nginx
      directory = {syslog_nginx_dir}
      max_size = 50M
      max_count = 10
      max_age = 720h
      """
    And a running supervisor with syslog enabled

    # Action: Send a syslog message with appname that doesn't match any rule
    When I send a syslog message "<13>Dec 25 13:00:00 localhost otherapp: Message from non-matching app"

    # Verification: Check that the message appears in the default log directory
    Then the syslog default log should contain "Message from non-matching app"
    # Verification: Check that the message does NOT appear in myapp or nginx logs
    And the syslog log for "myapp" should not contain "Message from non-matching app"
    And the syslog log for "nginx" should not contain "Message from non-matching app"
