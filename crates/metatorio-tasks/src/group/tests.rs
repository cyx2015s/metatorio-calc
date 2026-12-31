use super::*;
use crate::{check_cancelled, current_token};

#[test]
fn each_host_reserves_ids_and_only_the_owner_can_publish() {
    let pool = Tasks::default();
    let task = pool.begin("draft").unwrap();
    assert!(pool.begin("draft").is_err());
    assert!(pool.resume::<i64>("draft").is_err());
    assert!(Tasks::default().begin("draft").is_ok());
    pool.cancel("draft").unwrap();
    assert!(task.check().is_err());
    assert!(task.retain(Arc::new(17), 1).is_err());
    assert!(pool.begin("draft").is_err());
    drop(task);
    let task = pool.begin("draft").unwrap();
    assert!(!task.token().is_cancelled());
}

#[test]
fn retained_keys_are_typed_and_consuming_a_validated_result_is_atomic() {
    let pool = Tasks::default();
    let a = Arc::new(2_u32);
    pool.begin("a").unwrap().retain(a.clone(), 1).unwrap();
    assert!(pool.begin("a").is_err());
    assert!(pool.resume::<usize>("a").is_err());
    assert!(pool.get::<usize>("a").unwrap().is_none());
    let (next, value) = pool.resume::<u32>("a").unwrap();
    assert_eq!(value.as_deref(), Some(&2));
    pool.begin("b").unwrap().retain(Arc::new(true), 1).unwrap();
    assert!(next.check().is_ok());
    pool.begin("c").unwrap().retain(Arc::new(1u32), 1).unwrap();
    assert!(next.check().is_err());
    assert!(pool.get::<u32>("a").unwrap().is_none());
    assert!(pool.begin("a").is_err());
    assert!(next.consume().is_err());
    // Even the very same payload may be published by another operation.
    pool.begin("a").unwrap().retain(a, 1).unwrap();
    let (owner, value) = pool.resume::<u32>("a").unwrap();
    assert_eq!(value.as_deref(), Some(&2));
    owner.consume().unwrap();
    assert!(pool.get::<u32>("a").unwrap().is_none());
    assert_eq!(pool.get::<bool>("b").unwrap().as_deref(), Some(&true));
}

#[test]
fn eviction_and_cancel_do_not_run_finalizers_under_the_registry_lock() {
    struct Release(Arc<Tasks>);
    impl Drop for Release {
        fn drop(&mut self) {
            assert!(self.0.0.try_lock().is_ok());
        }
    }
    let tasks = Arc::new(Tasks::default());
    for id in ["old", "new"] {
        tasks
            .begin(id)
            .unwrap()
            .retain(Arc::new(Release(tasks.clone())), 1)
            .unwrap();
    }
    tasks.cancel("new").unwrap();
    assert_eq!(Arc::strong_count(&tasks), 1);
}

#[tokio::test]
async fn worker_observes_cancellation_and_cannot_publish_a_late_answer() {
    let tasks = Tasks::default();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let (go, after) = std::sync::mpsc::channel();
    let job = tasks.begin("slow").unwrap();
    let work = job.compute(move || {
        assert!(current_token().is_some());
        assert!(check_cancelled().is_ok());
        entered.send(()).unwrap();
        after
            .recv_timeout(std::time::Duration::from_secs(15))
            .unwrap();
        assert!(check_cancelled().is_err());
        Ok::<_, String>(42)
    });
    let cancel = async {
        ready.await.unwrap();
        tasks.cancel("slow").unwrap();
        go.send(()).unwrap();
    };
    let (reply, ()) = tokio::join!(work, cancel);
    assert!(reply.unwrap_err().contains("取消"));
    assert!(current_token().is_none());
}
