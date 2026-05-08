Feature: Process hierarchy metrics
  As a user, I want the supervisor to account for child processes' resource usage.

  Scenario: Service metrics include child processes
    Given a running supervisor
    When I add a service file "parent-service.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "sleep 60"
      Autostart=yes
      """
    And I run "runr daemon-reload"
    And I run "runr start parent-service"
    Then the service "parent-service" status should be "Running"
    And I save the PID of service "parent-service" as "parent_pid"

    # Mock parent proc status
    # Parent: VmRSS=1000kB, VmHWM=1500kB, utime=100, stime=200
    When I mock proc file "/{pid}/status" for service "parent-service" with:
      """
      Name:   sh
      State:  S (sleeping)
      Tgid:   {pid}
      Pid:    {pid}
      PPid:   1
      VmRSS:                1000 kB
      VmHWM:                1500 kB
      """
    And I mock proc file "/{pid}/stat" for service "parent-service" with:
      """
      {pid} (sh) S 1 {pid} 1 0 0 0 0 0 0 0 100 200 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
      """

    # Mock child process (PID 9999)
    # Child: VmRSS=2000kB, VmHWM=2500kB, utime=300, stime=400
    And I write to proc file "/9999/status" with pids:
      """
      Name:   child
      Pid:    9999
      PPid:   {parent_pid}
      VmRSS:                2000 kB
      VmHWM:                2500 kB
      """
    And I write to proc file "/9999/stat" with pids:
      """
      9999 (child) S {parent_pid} 9999 1 0 0 0 0 0 0 0 300 400 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
      """

    # Total expected:
    # VmRSS: (1000 + 2000) * 1024 = 3072000 bytes (summed across parent and children)
    # VmHWM: (1500 + 2500) * 1024 = 4096000 bytes (summed across parent and children)
    # CPU Ticks: (100 + 200) + (300 + 400) = 1000 ticks

    Then the service "parent-service" metrics should show 3072000 bytes VmRSS
    And the service "parent-service" metrics should show 4096000 bytes VmHWM
    And the service "parent-service" metrics should show 1000 total CPU ticks
