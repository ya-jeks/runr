Feature: Unit Listing TIME column
  As a user, I want to see relevant timestamps in the TIME column of the units list.

  Scenario: TIME column displays relevant timestamps for different unit kinds
    Given a running supervisor
    
    # 1. Service: should show the last start time
    When I add a service file "time-service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=yes
      """
    And I run "runr daemon-reload"
    And I wait for 1 seconds
    And I run "runr list"
    # Column order: NAME KIND STATE TIME SUMMARY
    Then the command output should match "time-service.service\s+Service\s+Running\s+\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"

    # 2. Timer: should show the next scheduled run
    When I add a timer file "time-timer.timer" with:
      """
      [Timer]
      OnCalendar=*-*-* *:*:0/1
      """
    And I run "runr daemon-reload"
    And I run "runr list"
    Then the command output should match "time-timer.timer\s+Timer\s+Started\s+\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"

    # 3. Cgroup: should show the time it was applied
    When I add a cgroup file "time-cgroup.cgroup" with:
      """
      [Cgroup]
      Name=time-cgroup
      MemoryMax=100M
      """
    And I run "runr daemon-reload"
    And I run "runr list"
    Then the command output should match "time-cgroup.cgroup\s+Cgroup\s+Loaded\s+\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}"
