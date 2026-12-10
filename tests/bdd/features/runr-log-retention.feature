Feature: Log retention only removes files created by runr

  The log directory of a service is regularly shared with files of other tools
  (the README points Directory= at /var/log/postgresql). Retention counts and
  removes only runr's own rotated files.

  Scenario: Rotation keeps the files of other tools in the log directory
    Given a running supervisor
    When I delete the directory "/tmp/runr-retention"
    And I add a file "/tmp/runr-retention/postgresql-2026-12-01.log" with:
      """
      postgresql own log
      """
    And I add a file "/tmp/runr-retention/wal-g-backup.log.gz" with:
      """
      backup tool log
      """
    And I add a service file "retention.service" with:
      """
      [Service]
      # A 200-byte line every 20 ms: one rotation per ten lines, however the
      # output is read. (A burst that was read in two chunks was rotated once.)
      ExecStart=/bin/sh -c "for i in $(seq 1 60); do echo 'line of service output padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding padding '; sleep 0.02; done; sleep 120"
      Restart=no

      [Log]
      Directory=/tmp/runr-retention
      FileSize=2K
      FileCount=2
      """
    And I trigger a units refresh
    And I wait for 3 seconds
    Then the file "/tmp/runr-retention/postgresql-2026-12-01.log" should contain "postgresql own log"
    And the file "/tmp/runr-retention/wal-g-backup.log.gz" should contain "backup tool log"
    # current.log, the two rotated files of runr and the two foreign files.
    And the directory "/tmp/runr-retention" should contain at least 5 files with wait 8 seconds
    And the service "retention" status should be "Running"

  Scenario: Two rotations in the same second keep separate archives
    Given a running supervisor
    When I delete the directory "/tmp/runr-retention-noloss"
    And I add a service file "retention-noloss.service" with:
      """
      [Service]
      # More than a pipe holds (64 KiB), so that it is written in several goes.
      ExecStart=/bin/sh -c "yes 'retention-noloss-line' | head -n 20000; sleep 120"
      Restart=no

      [Log]
      Directory=/tmp/runr-retention-noloss
      FileSize=2K
      FileCount=5
      """
    And I trigger a units refresh
    # The burst is written at once, so both rotations happen within one second.
    # They used to get the same archive name once the first one was compressed,
    # and the second archive overwrote the first one.
    Then the directory "/tmp/runr-retention-noloss" should contain at least 3 files with wait 5 seconds
    And the service "retention-noloss" status should be "Running"
