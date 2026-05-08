Feature: Proc filesystem mocking
  As a developer
  I want to mock proc filesystem
  To test resource metric collection

  Scenario: Mock service VmRSS memory
    Given a running supervisor with a service "test-metrics.service"
    When I wait for 1 seconds
    And I mock proc file "/{pid}/status" with:
      """
      Name:	test-metrics
      VmRSS:	1234 kB
      VmHWM:	5678 kB
      """
    Then the service "test-metrics" metrics should show 1263616 bytes VmRSS
