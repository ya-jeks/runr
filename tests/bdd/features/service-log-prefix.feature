Feature: Service Log Prefix
  Check that Prefix, PrefixSink, and PrefixFile apply correctly to mirror and file outputs.

  Scenario: Prefix applies to both file and mirror
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-both"
    And I add a service file "pfx-both.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'BOTH-TEST-MSG'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-both
      Sink=stdout
      Prefix=[PFX-%s]
      """
    And I trigger a units refresh
    Then the service "pfx-both" status should be "Running"
    And the file "/tmp/runr-logs-pfx-both/current.log" should contain "[PFX-pfx-both]BOTH-TEST-MSG"
    And the supervisor output should contain "[PFX-pfx-both]BOTH-TEST-MSG"

  Scenario: PrefixSink only affects mirror, not file
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-sink"
    And I add a service file "pfx-sink.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'SINK-ONLY-MSG'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-sink
      Sink=stdout
      PrefixSink=[SPX]
      """
    And I trigger a units refresh
    Then the service "pfx-sink" status should be "Running"
    And the supervisor output should contain "[SPX]SINK-ONLY-MSG"
    And the file "/tmp/runr-logs-pfx-sink/current.log" should contain "SINK-ONLY-MSG"
    And the file "/tmp/runr-logs-pfx-sink/current.log" should not contain "[SPX]"

  Scenario: PrefixFile only affects file, not mirror
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-file"
    And I add a service file "pfx-file.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'FILE-ONLY-MSG'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-file
      Sink=stdout
      PrefixFile=[FPX]
      """
    And I trigger a units refresh
    Then the service "pfx-file" status should be "Running"
    And the file "/tmp/runr-logs-pfx-file/current.log" should contain "[FPX]FILE-ONLY-MSG"
    And the supervisor output should contain "FILE-ONLY-MSG"

  Scenario: PrefixSink overrides Prefix for mirror
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-over-sink"
    And I add a service file "pfx-over-sink.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'OVERRIDE-SINK-MSG'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-over-sink
      Sink=stdout
      Prefix=[BASE]
      PrefixSink=[OVER]
      """
    And I trigger a units refresh
    Then the service "pfx-over-sink" status should be "Running"
    And the supervisor output should contain "[OVER]OVERRIDE-SINK-MSG"
    And the file "/tmp/runr-logs-pfx-over-sink/current.log" should contain "[BASE]OVERRIDE-SINK-MSG"
    And the file "/tmp/runr-logs-pfx-over-sink/current.log" should not contain "[OVER]"

  Scenario: PrefixFile overrides Prefix for file
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-over-file"
    And I add a service file "pfx-over-file.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo 'OVERRIDE-FILE-MSG'; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-over-file
      Sink=stdout
      Prefix=[BASE]
      PrefixFile=[FOVER]
      """
    And I trigger a units refresh
    Then the service "pfx-over-file" status should be "Running"
    And the file "/tmp/runr-logs-pfx-over-file/current.log" should contain "[FOVER]OVERRIDE-FILE-MSG"
    And the file "/tmp/runr-logs-pfx-over-file/current.log" should not contain "[BASE]"
    And the supervisor output should contain "[BASE]OVERRIDE-FILE-MSG"

  Scenario: Long line >8KB: Prefix works after truncation
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-long"
    And I add a service file "pfx-long.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "printf '%010000d' 0; echo; echo LONGMARK; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-long
      Sink=stdout
      Prefix=[PFX]
      """
    And I trigger a units refresh
    Then the service "pfx-long" status should be "Running"
    And the file "/tmp/runr-logs-pfx-long/current.log" should contain "[PFX]LONGMARK"
    And the supervisor output should contain "[PFX]LONGMARK"

  Scenario: Long line >8KB: PrefixFile and PrefixSink split correctly after truncation
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-long-split"
    And I add a service file "pfx-long-split.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "printf '%010000d' 0; echo; echo LONGMARK; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-long-split
      Sink=stdout
      PrefixFile=[FLONG]
      PrefixSink=[SLONG]
      """
    And I trigger a units refresh
    Then the service "pfx-long-split" status should be "Running"
    And the file "/tmp/runr-logs-pfx-long-split/current.log" should contain "[FLONG]LONGMARK"
    And the file "/tmp/runr-logs-pfx-long-split/current.log" should not contain "[SLONG]"
    And the supervisor output should contain "[SLONG]LONGMARK"

  Scenario: %S stream indicator differentiates stdout and stderr
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-stream"
    And I add a service file "pfx-stream.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo OUTMSG; echo ERRMSG >&2; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-stream
      Prefix=[%S]
      """
    And I trigger a units refresh
    Then the service "pfx-stream" status should be "Running"
    And the file "/tmp/runr-logs-pfx-stream/current.log" should contain "[O]OUTMSG"
    And the file "/tmp/runr-logs-pfx-stream/current.log" should contain "[E]ERRMSG"

  Scenario: %p shows actual PID
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-pid"
    And I add a service file "pfx-pid.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo PIDTEST; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-pid
      Prefix=[%p]
      """
    And I trigger a units refresh
    Then the service "pfx-pid" status should be "Running"
    And the file "/tmp/runr-logs-pfx-pid/current.log" should not contain "[?]PIDTEST"
    And the file "/tmp/runr-logs-pfx-pid/current.log" should match pattern "\[\d+\]PIDTEST"

  Scenario: %R increments on restart
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-restart"
    And I add a service file "pfx-restart.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo RMSG; exit 1"
      Autostart=yes
      Restart=always
      RestartSec=1s

      [Log]
      Directory=/tmp/runr-logs-pfx-restart
      Prefix=[R%R]
      """
    And I trigger a units refresh
    Then the file "/tmp/runr-logs-pfx-restart/current.log" should contain "[R0]RMSG"
    And the file "/tmp/runr-logs-pfx-restart/current.log" should contain "[R1]RMSG"

  Scenario: %d renders date YYYY-MM-DD
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-date"
    And I add a service file "pfx-date.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo DATEMSG; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-date
      Prefix=[%d]
      """
    And I trigger a units refresh
    Then the service "pfx-date" status should be "Running"
    And the file "/tmp/runr-logs-pfx-date/current.log" should match pattern "\[\d{4}-\d{2}-\d{2}\]DATEMSG"

  Scenario: %T renders time HH:MM:SS.mmm
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-time"
    And I add a service file "pfx-time.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo TIMEMSG; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-time
      Prefix=[%T]
      """
    And I trigger a units refresh
    Then the service "pfx-time" status should be "Running"
    And the file "/tmp/runr-logs-pfx-time/current.log" should match pattern "\[\d{2}:\d{2}:\d{2}\.\d{3}\]TIMEMSG"

  Scenario: %I renders ISO 8601 timestamp
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-iso"
    And I add a service file "pfx-iso.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo ISOMSG; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-iso
      Prefix=[%I]
      """
    And I trigger a units refresh
    Then the service "pfx-iso" status should be "Running"
    And the file "/tmp/runr-logs-pfx-iso/current.log" should match pattern "\[\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}[+-]\d{2}:\d{2}\]ISOMSG"

  Scenario: %U renders Unix epoch
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-epoch"
    And I add a service file "pfx-epoch.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo EPOCHMSG; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-epoch
      Prefix=[%U]
      """
    And I trigger a units refresh
    Then the service "pfx-epoch" status should be "Running"
    And the file "/tmp/runr-logs-pfx-epoch/current.log" should match pattern "\[\d+\.\d{3}\]EPOCHMSG"

  Scenario: Combined placeholders render together
    Given a running supervisor
    When I delete the directory "/tmp/runr-logs-pfx-combo"
    And I add a service file "pfx-combo.service" with:
      """
      [Service]
      ExecStart=/bin/sh -c "echo COMBO; sleep 100"
      Autostart=yes

      [Log]
      Directory=/tmp/runr-logs-pfx-combo
      Prefix=[%d %T %s %S]
      """
    And I trigger a units refresh
    Then the service "pfx-combo" status should be "Running"
    And the file "/tmp/runr-logs-pfx-combo/current.log" should match pattern "\[\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3} pfx-combo O\]COMBO"
