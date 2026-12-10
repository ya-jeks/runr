@env-debug
Feature: Service Environment Variables
  Check that services correctly receive environment variables from .service files.

  Scenario: Service receives simple environment variable
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-test"
    And I add a service file "env-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"VAR=$MY_VAR\" > /tmp/runr-env-test/output.log; sleep 100"
      Autostart=yes
      Environment=MY_VAR=hello_world

      [Log]
      Directory=/tmp/runr-env-test
      """
    And I trigger a units refresh
    Then the service "env-test" status should be "Running"
    And the log file "/tmp/runr-env-test/output.log" should contain "VAR=hello_world"

  Scenario: Service receives multiple environment variables
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-multi"
    And I add a service file "env-multi.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"VAR1=$VAR1 VAR2=$VAR2\" > /tmp/runr-env-multi/output.log; sleep 100"
      Autostart=yes
      Environment=VAR1=first VAR2=second

      [Log]
      Directory=/tmp/runr-env-multi
      """
    And I trigger a units refresh
    Then the service "env-multi" status should be "Running"
    And the log file "/tmp/runr-env-multi/output.log" should contain "VAR1=first VAR2=second"

  Scenario: Service receives environment variables from multiple lines
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-lines"
    And I add a service file "env-lines.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"A=$VAL_A B=$VAL_B\" > /tmp/runr-env-lines/output.log; sleep 100"
      Autostart=yes
      Environment=VAL_A=AAA
      Environment=VAL_B=BBB

      [Log]
      Directory=/tmp/runr-env-lines
      """
    And I trigger a units refresh
    Then the service "env-lines" status should be "Running"
    And the log file "/tmp/runr-env-lines/output.log" should contain "A=AAA B=BBB"

  Scenario: Service receives environment variables from EnvironmentFile
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-file"
    And I add a file "/tmp/runr-env-file/vars.env" with:
      """
      FILE_VAR=from_file
      ANOTHER_VAR=more_data
      """
    And I add a service file "env-file-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"FV=$FILE_VAR AV=$ANOTHER_VAR\" > /tmp/runr-env-file/output.log; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-file/vars.env

      [Log]
      Directory=/tmp/runr-env-file
      """
    And I trigger a units refresh
    Then the service "env-file-test" status should be "Running"
    And the log file "/tmp/runr-env-file/output.log" should contain "FV=from_file AV=more_data"

  Scenario: Service ignores missing optional EnvironmentFile
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-opt"
    And I add a service file "env-opt-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"DONE\" > /tmp/runr-env-opt/output.log; sleep 100"
      Autostart=yes
      EnvironmentFile=-/tmp/notexists.env

      [Log]
      Directory=/tmp/runr-env-opt
      """
    And I trigger a units refresh
    Then the service "env-opt-test" status should be "Running"
    And the log file "/tmp/runr-env-opt/output.log" should contain "DONE"

  Scenario: Environment variable in service file overrides EnvironmentFile
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-override"
    And I add a file "/tmp/runr-env-override/vars.env" with:
      """
      MY_VAR=from_file
      OTHER_VAR=only_in_file
      """
    And I add a service file "env-override.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"VAR=$MY_VAR OTHER=$OTHER_VAR\" > /tmp/runr-env-override/output.log; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-override/vars.env
      Environment=MY_VAR=from_service

      [Log]
      Directory=/tmp/runr-env-override
      """
    And I trigger a units refresh
    Then the service "env-override" status should be "Running"
    And the log file "/tmp/runr-env-override/output.log" should contain "VAR=from_service OTHER=only_in_file"

  Scenario: EnvironmentFile strips quotes from values like systemd
    # This test verifies that runr strips surrounding quotes from environment
    # variable values in EnvironmentFile, matching systemd behavior.
    # Example: JANUS_CLIENT_DATABASE="host=/var/run/postgresql dbname=test"
    # should result in: JANUS_CLIENT_DATABASE=host=/var/run/postgresql dbname=test
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-quotes"
    And I add a file "/tmp/runr-env-quotes/vars.env" with:
      """
      DOUBLE_QUOTED="hello world"
      SINGLE_QUOTED='single value'
      COMPLEX_VALUE="host=/var/run/postgresql dbname=test user=postgres"
      NO_QUOTES=plain value
      """
    And I add a service file "env-quotes-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"DQ=$DOUBLE_QUOTED|SQ=$SINGLE_QUOTED|CV=$COMPLEX_VALUE|NQ=$NO_QUOTES\" > /tmp/runr-env-quotes/output.log; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-quotes/vars.env

      [Log]
      Directory=/tmp/runr-env-quotes
      """
    And I trigger a units refresh
    Then the service "env-quotes-test" status should be "Running"
    And the log file "/tmp/runr-env-quotes/output.log" should contain "DQ=hello world|SQ=single value|CV=host=/var/run/postgresql dbname=test user=postgres|NQ=plain value"

  Scenario: Service with missing required EnvironmentFile fails then recovers when file is created
    # This test verifies that:
    # 1. A service with a required (non-optional) EnvironmentFile that doesn't exist keeps
    #    retrying its start (Backoff, Restart=always by default)
    # 2. When the EnvironmentFile is created, the service automatically recovers and transitions to Running
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-missing"
    And I add a service file "env-missing-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"VAR=$REQUIRED_VAR\" > /tmp/runr-env-missing/output.log; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-missing/required.env

      [Log]
      Directory=/tmp/runr-env-missing
      """
    And I trigger a units refresh
    Then the service "env-missing-test" status should be "Backoff"
    And the service "env-missing-test" restart count should be at least 1
    When I add a file "/tmp/runr-env-missing/required.env" with:
      """
      REQUIRED_VAR=now_exists
      """
    Then the service "env-missing-test" status should be "Running"
    And the log file "/tmp/runr-env-missing/output.log" should contain "VAR=now_exists"

  Scenario: Environment variables are expanded in ExecStart command line
    # This test verifies that environment variables like $ARGS are expanded
    # in the ExecStart command line itself, not just passed to the shell.
    # This matches systemd behavior where $VAR and ${VAR} are substituted
    # before the command is executed.
    # The OUTPUT_PATH variable is expanded by runr before shell execution.
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-expand"
    And I add a file "/tmp/runr-env-expand/config.env" with:
      """
      OUTPUT_PATH=/tmp/runr-env-expand/result.txt
      MESSAGE=hello_from_env
      """
    And I add a service file "env-expand-test.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo $MESSAGE > $OUTPUT_PATH; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-expand/config.env

      [Log]
      Directory=/tmp/runr-env-expand
      """
    And I trigger a units refresh
    Then the service "env-expand-test" status should be "Running"
    And the log file "/tmp/runr-env-expand/result.txt" should contain "hello_from_env"

  Scenario: Environment variables with braces are expanded in ExecStart
    # Test ${VAR} syntax in addition to $VAR
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-braces-unique"
    And I add a file "/tmp/runr-env-braces-unique/vars.env" with:
      """
      CMD_ARGS=--flag1 --flag2
      OUTPUT_FILE=/tmp/runr-env-braces-unique/output.log
      """
    And I add a service file "env-braces-unique.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'args: ${CMD_ARGS}' > ${OUTPUT_FILE}; sleep 100"
      Autostart=yes
      EnvironmentFile=/tmp/runr-env-braces-unique/vars.env

      [Log]
      Directory=/tmp/runr-env-braces-unique
      """
    And I trigger a units refresh
    Then the service "env-braces-unique" status should be "Running"
    And the log file "/tmp/runr-env-braces-unique/output.log" should contain "args: --flag1 --flag2"

  Scenario: Environment values with spaces are quoted like in systemd
    Given a running supervisor
    When I delete the directory "/tmp/runr-env-spaces"
    # Quotes keep the words of one assignment together. They used to be split
    # into `A="one`, `two"` and so on: the quotes ended up in the value.
    When I add a service file "env-spaces.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo \"A=[$A] B=[$B] C=[$C]\" > /tmp/runr-env-spaces/output.log; sleep 100"
      Autostart=yes
      Environment="A=one two" B="three four" C='five six'

      [Log]
      Directory=/tmp/runr-env-spaces
      """
    And I trigger a units refresh
    Then the service "env-spaces" status should be "Running"
    And the log file "/tmp/runr-env-spaces/output.log" should contain "A=[one two] B=[three four] C=[five six]"

  Scenario: A variable without an assignment is a configuration error
    Given a running supervisor
    # `TYPO` has no value. It used to be dropped without a word and the service
    # ran with another environment than the one written in the unit file.
    When I add an invalid service file "env-typo.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 100"
      Autostart=yes
      Environment=TYPO B=2
      """
    And I run "runr daemon-reload" expecting failure
    Then the command output should contain "env-typo.service"
    And the command output should contain "'TYPO' is not a NAME=VALUE assignment"
