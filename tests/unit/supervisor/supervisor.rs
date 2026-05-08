#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use runr::supervisor::actor::{ServiceActor, ServiceCommand, ServiceEvent, ServiceState};
use runr::supervisor::actor::simple::SimpleServiceActor;
use runr::supervisor::process::runner_unix::RealProcessRunner;
use runr::supervisor::supervisor::SimpleSupervisor;
use runr::config::service::{ServiceSection, RestartPolicy};

fn svc_with_exec(name: &str, exec: &str) -> (String, ServiceSection) {
    (name.to_string(), ServiceSection { name: Some(name.to_string()), exec_start: exec.into(), ..Default::default() })
}

#[tokio::test]
async fn register_and_fanin_events_and_start_all() {
    let runner = Arc::new(RealProcessRunner::new());
    let (n1, s1) = svc_with_exec("a1", "/bin/sh -c 'echo a1; sleep 0.1'");
    let (n2, s2) = svc_with_exec("a2", "/bin/sh -c 'echo a2; sleep 0.1'");

    let mut a1 = SimpleServiceActor::new(n1.clone(), s1, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));
    let mut a2 = SimpleServiceActor::new(n2.clone(), s2, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));

    let h1 = a1.handle();
    let h2 = a2.handle();
    let ev1 = a1.take_event_rx().expect("ev1");
    let ev2 = a2.take_event_rx().expect("ev2");

    let j1 = tokio::spawn(async move { Box::new(a1).run().await });
    let j2 = tokio::spawn(async move { Box::new(a2).run().await });

    let mut sup = SimpleSupervisor::new();
    sup.register_with_events(h1.clone(), ev1).expect("reg1");
    sup.register_with_events(h2.clone(), ev2).expect("reg2");

    let mut ev_rx = sup.subscribe_events().expect("sub");

    // Параллельно запускаем оба
    sup.start_all().await.expect("start_all");

    // Ждём хотя бы два события StateChanged(Running)
    let mut running_seen = 0usize;
    let mut deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged{ state: ServiceState::Running, ..}) = maybe { running_seen += 1; }
                if running_seen >= 2 { break; }
            }
        }
    }
    assert!(running_seen >= 2, "should see running events from 2 services");

    // Статусы
    let list = sup.list_statuses().await.expect("list");
    assert_eq!(list.len(), 2);

    // Остановим и закроем
    sup.stop_all().await.expect("stop_all");
    sup.shutdown().await.expect("shutdown");
    let _ = j1.await.unwrap().unwrap();
    let _ = j2.await.unwrap().unwrap();
}

// ---------------- Unit-like tests for Supervisor fan-in and broadcast ----------------

#[tokio::test]
async fn supervisor_should_fanin_events_from_multiple_services() {
    let runner = Arc::new(RealProcessRunner::new());
    let (n1, s1) = svc_with_exec("b1", "/bin/sh -c 'sleep 0.05'");
    let (n2, s2) = svc_with_exec("b2", "/bin/sh -c 'sleep 0.05'" );

    let mut a1 = SimpleServiceActor::new(n1.clone(), s1, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));
    let mut a2 = SimpleServiceActor::new(n2.clone(), s2, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));

    let h1 = a1.handle();
    let h2 = a2.handle();
    let ev1 = a1.take_event_rx().expect("ev1");
    let ev2 = a2.take_event_rx().expect("ev2");

    let _j1 = tokio::spawn(async move { Box::new(a1).run().await });
    let _j2 = tokio::spawn(async move { Box::new(a2).run().await });

    let mut sup = SimpleSupervisor::new();
    sup.register_with_events(h1.clone(), ev1).unwrap();
    sup.register_with_events(h2.clone(), ev2).unwrap();
    let mut rx = sup.subscribe_events().unwrap();

    sup.start_all().await.unwrap();

    let mut running = 0usize;
    let mut d = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(d);
    while running < 2 {
        tokio::select!{
            _ = &mut d => break,
            maybe = rx.recv() => { if let Some(ServiceEvent::StateChanged{ state: ServiceState::Running, ..}) = maybe { running += 1; } }
        }
    }
    assert!(running >= 2);
}

#[tokio::test]
async fn supervisor_broadcast_commands_and_statuses() {
    let runner = Arc::new(RealProcessRunner::new());
    let (n1, s1) = svc_with_exec("c1", "/bin/sh -c 'sleep 0.1'" );
    let (n2, s2) = svc_with_exec("c2", "/bin/sh -c 'sleep 0.1'" );
    let mut a1 = SimpleServiceActor::new(n1.clone(), s1, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));
    let mut a2 = SimpleServiceActor::new(n2.clone(), s2, None, runner.clone(), Duration::from_millis(200), RestartPolicy::No, Duration::from_millis(50));
    let h1 = a1.handle();
    let h2 = a2.handle();
    let ev1 = a1.take_event_rx().expect("ev1");
    let ev2 = a2.take_event_rx().expect("ev2");
    let _j1 = tokio::spawn(async move { Box::new(a1).run().await });
    let _j2 = tokio::spawn(async move { Box::new(a2).run().await });

    let mut sup = SimpleSupervisor::new();
    sup.register_with_events(h1.clone(), ev1).unwrap();
    sup.register_with_events(h2.clone(), ev2).unwrap();

    // broadcast start
    sup.start_all().await.unwrap();
    // немного подождём и проверим статусы
    tokio::time::sleep(Duration::from_millis(80)).await;
    let statuses = sup.list_statuses().await.unwrap();
    assert_eq!(statuses.len(), 2);
    assert!(statuses.iter().all(|s| s.state == ServiceState::Running));

    // per-service stop and reload commands should not fail
    sup.stop(&n1).await.unwrap();
    sup.reload(&n2).await.unwrap();
}
