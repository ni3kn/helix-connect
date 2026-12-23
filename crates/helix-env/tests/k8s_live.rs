//! Live tests against a real cluster. Ignored by default; with a cluster (kind):
//! `HELIX_K8S_CONTEXT=kind-helix cargo test -p helix-env --test k8s_live -- --ignored`

use helix_env::k8s::{self, K8sError, Kubectl};
use helix_shell::LocalHost;

fn context() -> String {
    std::env::var("HELIX_K8S_CONTEXT").unwrap_or_else(|_| "kind-helix".into())
}

fn kubectl() -> Kubectl {
    Kubectl {
        context: Some(context()),
        sudo: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_contexts_namespaces_pods_and_pod_check() {
    let host = LocalHost::default();
    let contexts = k8s::contexts(&host, &Kubectl::default()).await.unwrap();
    assert!(contexts.iter().any(|c| c.name == context()), "{contexts:?}");

    let k = kubectl();
    let namespaces = k8s::namespaces(&host, &k).await.unwrap();
    let listed = namespaces.listed.expect("an admin may list namespaces");
    for ns in ["default", "kube-system"] {
        assert!(listed.iter().any(|n| n == ns), "{listed:?}");
    }

    let pods = k8s::pods(&host, &k, "kube-system").await.unwrap();
    let running = pods
        .iter()
        .find(|p| p.status == "Running" && p.containers.iter().any(|c| c.running))
        .unwrap_or_else(|| panic!("no running pod in kube-system: {pods:?}"));
    let container = &running.containers.iter().find(|c| c.running).unwrap().name;
    k8s::pod_check(&host, &k, "kube-system", &running.name, container)
        .await
        .unwrap();
    assert_eq!(
        k8s::pod_check(&host, &k, "kube-system", &running.name, "no-such-container").await,
        Err(K8sError::ContainerNotRunning)
    );
    assert_eq!(
        k8s::pod_check(&host, &k, "kube-system", "helix-no-such-pod", container).await,
        Err(K8sError::PodNotFound)
    );
    // A namespace that does not exist simply has no pods (measured).
    assert!(
        k8s::pods(&host, &k, "helix-no-such-namespace")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Kubernetes cluster (kind)"]
async fn live_unknown_context() {
    let host = LocalHost::default();
    let k = Kubectl {
        context: Some("helix-no-such-context".into()),
        sudo: false,
    };
    assert_eq!(
        k8s::namespaces(&host, &k).await,
        Err(K8sError::ContextNotFound)
    );
    assert_eq!(
        k8s::pods(&host, &k, "default").await,
        Err(K8sError::ContextNotFound)
    );
}
