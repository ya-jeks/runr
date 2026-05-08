Feature: Cgroup Unit Management
  As a system administrator
  I want to manage cgroup units
  To limit resource usage for services

  Scenario: Create and update cgroup unit
    Given a running supervisor
    When I add a cgroup file "memory-limit.cgroup" with:
      """
      [Cgroup]
      Name=memory-limit
      MemoryMax=100M
      CPUMax=50%
      """
    And I trigger a units refresh
    Then the cgroup file "/memory-limit/memory.max" should exist
    And the cgroup file "/memory-limit/memory.max" content should be "104857600"
    And the cgroup file "/memory-limit/cpu.max" should exist
    And the cgroup file "/memory-limit/cpu.max" content should be "50000 100000"

    When I add a cgroup file "memory-limit.cgroup" with:
      """
      [Cgroup]
      Name=memory-limit
      MemoryMax=200M
      CPUMax=20%
      """
    And I trigger a units refresh
    Then the cgroup file "/memory-limit/memory.max" content should be "209715200"
    And the cgroup file "/memory-limit/cpu.max" content should be "20000 100000"

  Scenario: Write PID to cgroup.procs
    Given a running supervisor
    When I add a cgroup file "memory-limit.cgroup" with:
      """
      [Cgroup]
      Name=memory-limit
      MemoryMax=100M
      """
    And I trigger a units refresh
    When I add a service file "test-pid.service" with:
      """
      [Service]
      ExecStart=sleep 10
      CgroupProcPidsFile={cgroup_dir}/memory-limit/cgroup.procs
      """
    And I trigger a units refresh
    And I start the service "test-pid"
    Then the cgroup file "/memory-limit/cgroup.procs" should exist
    And the cgroup file "/memory-limit/cgroup.procs" should contain "test-pid" pid
