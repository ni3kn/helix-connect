use super::*;
use helix_shell::testing::{FakeHost, FakeReply};

fn out(status: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        status: Some(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

fn ok(stdout: &str) -> FakeReply {
    FakeReply::Ok(out(0, stdout, ""))
}

fn fail(status: i32, stdout: &str, stderr: &str) -> FakeReply {
    FakeReply::Ok(out(status, stdout, stderr))
}

fn strs(argv: &[String]) -> Vec<&str> {
    argv.iter().map(String::as_str).collect()
}

fn ctr(name: &str, running: bool) -> PodContainer {
    PodContainer {
        name: name.into(),
        running,
    }
}

fn pod<'a>(pods: &'a [Pod], name: &str) -> &'a Pod {
    pods.iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no pod {name}"))
}

const EKS: &str = "arn:aws:eks:eu-west-1:123456789012:cluster/prod";

/// `kubectl config view -o json` (secrets are redacted by kubectl itself).
const CONFIG_VIEW: &str = r#"{
    "kind": "Config",
    "apiVersion": "v1",
    "clusters": [{"name": "kind-helix", "cluster": {"server": "https://127.0.0.1:54686", "certificate-authority-data": "DATA+OMITTED"}}],
    "users": [{"name": "kind-helix", "user": {"client-certificate-data": "DATA+OMITTED", "client-key-data": "DATA+OMITTED"}}],
    "contexts": [
        {"name": "kind-helix", "context": {"cluster": "kind-helix", "user": "kind-helix"}},
        {"name": "kind-helix-restricted", "context": {"cluster": "kind-helix", "user": "restricted-user", "namespace": "helix-probe"}},
        {"name": "arn:aws:eks:eu-west-1:123456789012:cluster/prod", "context": {"cluster": "prod", "user": "prod", "namespace": ""}}
    ],
    "current-context": "kind-helix"
}"#;

/// Without a kubeconfig (measured): the lists are null and current-context is "".
const NO_KUBECONFIG: &str = r#"{"kind":"Config","apiVersion":"v1","clusters":null,"users":null,"contexts":null,"current-context":""}"#;

/// `config view --minify -o json` for a context without a namespace.
const MINIFY_PLAIN: &str = r#"{"kind":"Config","apiVersion":"v1","clusters":[{"name":"kind-helix","cluster":{"server":"https://127.0.0.1:54686"}}],"users":[{"name":"kind-helix","user":{"client-key-data":"DATA+OMITTED"}}],"contexts":[{"name":"kind-helix","context":{"cluster":"kind-helix","user":"kind-helix"}}],"current-context":"kind-helix"}"#;

const MINIFY_RESTRICTED: &str = r#"{"kind":"Config","apiVersion":"v1","contexts":[{"name":"kind-helix-restricted","context":{"cluster":"kind-helix","user":"restricted-user","namespace":"helix-probe"}}],"current-context":"kind-helix-restricted"}"#;

const NS_LIST: &str = r#"{"apiVersion":"v1","items":[
    {"apiVersion":"v1","kind":"Namespace","metadata":{"name":"kube-system"},"status":{"phase":"Active"}},
    {"apiVersion":"v1","kind":"Namespace","metadata":{"name":"default"},"status":{"phase":"Active"}},
    {"apiVersion":"v1","kind":"Namespace","metadata":{"name":"helix-probe"},"status":{"phase":"Active"}}
],"kind":"List","metadata":{"resourceVersion":""}}"#;

/// kubectl prints an empty list on stdout even when listing is forbidden (exit 1).
const EMPTY_LIST: &str =
    r#"{"apiVersion":"v1","items":[],"kind":"List","metadata":{"resourceVersion":""}}"#;

const FORBIDDEN_NS: &str = "Error from server (Forbidden): namespaces is forbidden: User \"system:serviceaccount:helix-probe:restricted\" cannot list resource \"namespaces\" in API group \"\" at the cluster scope\n";

/// A refused connection: klog noise first, kubectl's own message last.
const REFUSED: &str = r#"E1207 22:18:11.358422   37440 memcache.go:265] "Unhandled Error" err="couldn't get current server API group list: Get \"https://127.0.0.1:1/api?timeout=10s\": dial tcp 127.0.0.1:1: connectex: No connection could be made because the target machine actively refused it."
E1207 22:18:11.358931   37440 memcache.go:265] "Unhandled Error" err="couldn't get current server API group list"
Unable to connect to the server: dial tcp 127.0.0.1:1: connectex: No connection could be made because the target machine actively refused it.
"#;

/// `kubectl exec` into a pod without `sh` (pause image, containerd): exit 1.
const NO_SH: &str = "error: Internal error occurred: Internal error occurred: error executing command in container: failed to exec in container: failed to start exec \"d72755ba973cd271e973d0d2a05b061b7df20f640cd2c8e22cf6f8880c43de2e\": OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH\n";

/// `kubectl get pods -o json`, trimmed to the fields Helix reads plus some noise.
const PODS: &str = r#"{"apiVersion":"v1","kind":"List","metadata":{"resourceVersion":""},"items":[
  {"metadata":{"name":"web-7d9f","namespace":"shop"},
   "spec":{"containers":[{"name":"nginx","image":"nginx:1.27"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"nginx","ready":true,"restartCount":0,"state":{"running":{"startedAt":"2026-12-07T21:17:15Z"}}}]}},
  {"metadata":{"name":"multi","annotations":{"kubectl.kubernetes.io/default-container":"second"}},
   "spec":{"containers":[{"name":"first"},{"name":"second"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"first","ready":true,"state":{"running":{"startedAt":"2026-12-07T21:17:15Z"}}},
     {"name":"second","ready":false,"state":{"terminated":{"exitCode":1,"reason":"Error"}}}]}},
  {"metadata":{"name":"ghost-default","annotations":{"kubectl.kubernetes.io/default-container":"ghost"}},
   "spec":{"containers":[{"name":"a"},{"name":"b"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"a","ready":true,"state":{"running":{}}},
     {"name":"b","ready":true,"state":{"running":{}}}]}},
  {"metadata":{"name":"pending"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Pending","containerStatuses":null}},
  {"metadata":{"name":"creating"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Pending","conditions":[{"type":"PodScheduled","status":"False","reason":"Unschedulable"}]}},
  {"metadata":{"name":"pull"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Pending","containerStatuses":[
     {"name":"main","ready":false,"started":false,"state":{"waiting":{"reason":"ImagePullBackOff","message":"Back-off pulling image"}}}]}},
  {"metadata":{"name":"crash"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"main","ready":false,"lastState":{"terminated":{"exitCode":1,"reason":"Error"}},"state":{"waiting":{"reason":"CrashLoopBackOff"}}}]}},
  {"metadata":{"name":"crash-between"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"main","ready":false,"state":{"terminated":{"exitCode":1,"reason":"Error"}}}]}},
  {"metadata":{"name":"init-pod"},
   "spec":{"initContainers":[{"name":"init"}],"containers":[{"name":"main"}]},
   "status":{"phase":"Running",
     "initContainerStatuses":[{"name":"init","ready":true,"state":{"terminated":{"exitCode":0,"reason":"Completed"}}}],
     "containerStatuses":[{"name":"main","ready":true,"state":{"running":{}}}]}},
  {"metadata":{"name":"job-x"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Succeeded","containerStatuses":[
     {"name":"main","ready":false,"state":{"terminated":{"exitCode":0,"reason":"Completed"}}}]}},
  {"metadata":{"name":"old","deletionTimestamp":"2026-12-07T21:30:00Z"},
   "spec":{"containers":[{"name":"main"}]},
   "status":{"phase":"Running","containerStatuses":[
     {"name":"main","ready":true,"state":{"running":{}}}]}}
]}"#;

/// `kubectl get pod api -o json`: the default container waits, the other runs.
const SINGLE_POD: &str = r#"{"apiVersion":"v1","kind":"Pod",
  "metadata":{"name":"api","annotations":{"kubectl.kubernetes.io/default-container":"app"}},
  "spec":{"containers":[{"name":"sidecar"},{"name":"app"}]},
  "status":{"phase":"Running","containerStatuses":[
    {"name":"sidecar","ready":true,"state":{"running":{}}},
    {"name":"app","ready":false,"state":{"waiting":{"reason":"CrashLoopBackOff"}}}]}}"#;

#[test]
fn argv_shapes() {
    let plain = Kubectl::default();
    assert_eq!(plain.argv(&["get", "ns"]), ["kubectl", "get", "ns"]);
    let eks = Kubectl {
        context: Some(EKS.into()),
        sudo: true,
    };
    assert_eq!(
        eks.argv(&["get", "ns"]),
        [
            "sudo",
            "-n",
            "kubectl",
            "--context=arn:aws:eks:eu-west-1:123456789012:cluster/prod",
            "get",
            "ns"
        ]
    );
    let kind = Kubectl {
        context: Some("kind-helix".into()),
        sudo: false,
    };
    assert_eq!(
        contexts_argv(&plain),
        ["kubectl", "config", "view", "-o", "json"]
    );
    assert_eq!(
        minify_argv(&kind),
        [
            "kubectl",
            "--context=kind-helix",
            "config",
            "view",
            "--minify",
            "-o",
            "json"
        ]
    );
    assert_eq!(
        namespaces_argv(&plain),
        ["kubectl", "get", "ns", "-o", "json", "--request-timeout=5s"]
    );
    assert_eq!(
        pods_argv(&plain, "web"),
        [
            "kubectl",
            "get",
            "pods",
            "-n",
            "web",
            "-o",
            "json",
            "--request-timeout=5s"
        ]
    );
    assert_eq!(
        pod_argv(&plain, "web", "api-1"),
        [
            "kubectl",
            "get",
            "pod",
            "api-1",
            "-n",
            "web",
            "-o",
            "json",
            "--request-timeout=5s"
        ]
    );
    assert_eq!(
        kind.exec_shell("web", "api-1", "app"),
        [
            "kubectl",
            "--context=kind-helix",
            "-n",
            "web",
            "exec",
            "-it",
            "api-1",
            "-c",
            "app",
            "--",
            "sh",
            "-c",
            BASH_OR_SH
        ]
    );
    assert_eq!(
        kind.exec_prefix("web", "api-1", "app"),
        [
            "kubectl",
            "--context=kind-helix",
            "-n",
            "web",
            "exec",
            "-i",
            "api-1",
            "-c",
            "app",
            "--"
        ]
    );
}

#[test]
fn names_are_checked() {
    assert!(valid_name("web-7d9f"));
    assert!(valid_name("kube-system"));
    assert!(valid_name("my.pod-1"));
    assert!(valid_name("0"));
    assert!(!valid_name(""));
    assert!(!valid_name("-n"));
    assert!(!valid_name("Web"));
    assert!(!valid_name("a b"));
    assert!(!valid_name("web-"));
    assert!(!valid_name(&"a".repeat(254)));
}

#[test]
fn parses_contexts_sorted_with_current_and_namespace() {
    assert_eq!(
        parse_contexts(CONFIG_VIEW.as_bytes()).unwrap(),
        vec![
            Context {
                name: EKS.into(),
                namespace: None,
                current: false
            },
            Context {
                name: "kind-helix".into(),
                namespace: None,
                current: true
            },
            Context {
                name: "kind-helix-restricted".into(),
                namespace: Some("helix-probe".into()),
                current: false
            },
        ]
    );
}

#[test]
fn null_lists_without_a_kubeconfig_are_empty() {
    assert_eq!(parse_contexts(NO_KUBECONFIG.as_bytes()).unwrap(), vec![]);
    assert!(matches!(parse_contexts(b"{nope"), Err(K8sError::Other(_))));
}

#[test]
fn context_namespace_or_default() {
    assert_eq!(
        parse_context_namespace(MINIFY_RESTRICTED.as_bytes()).unwrap(),
        "helix-probe"
    );
    assert_eq!(
        parse_context_namespace(MINIFY_PLAIN.as_bytes()).unwrap(),
        "default"
    );
    assert_eq!(
        parse_context_namespace(NO_KUBECONFIG.as_bytes()),
        Err(K8sError::ContextNotFound)
    );
}

#[test]
fn namespaces_are_sorted() {
    assert_eq!(
        parse_namespaces(NS_LIST.as_bytes()).unwrap(),
        ["default", "helix-probe", "kube-system"]
    );
    assert!(parse_namespaces(EMPTY_LIST.as_bytes()).unwrap().is_empty());
}

#[test]
fn pods_are_sorted_by_name() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    let names: Vec<_> = pods.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "crash",
            "crash-between",
            "creating",
            "ghost-default",
            "init-pod",
            "job-x",
            "multi",
            "old",
            "pending",
            "pull",
            "web-7d9f"
        ]
    );
    assert!(parse_pods(EMPTY_LIST.as_bytes()).unwrap().is_empty());
}

#[test]
fn a_running_pod_with_one_container() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    assert_eq!(
        pod(&pods, "web-7d9f"),
        &Pod {
            name: "web-7d9f".into(),
            status: "Running".into(),
            ready: (1, 1),
            containers: vec![ctr("nginx", true)],
        }
    );
}

#[test]
fn the_default_container_comes_first_and_a_stopped_one_does_not_run() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    let multi = pod(&pods, "multi");
    assert_eq!(multi.containers, [ctr("second", false), ctr("first", true)]);
    assert_eq!(multi.ready, (1, 2));
    // A container still runs, so its sibling's "Error" is not the pod's status.
    assert_eq!(multi.status, "Running");
    // An annotation that names no container changes nothing.
    assert_eq!(
        pod(&pods, "ghost-default").containers,
        [ctr("a", true), ctr("b", true)]
    );
}

#[test]
fn null_or_missing_container_statuses_mean_not_running() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    for name in ["pending", "creating"] {
        let p = pod(&pods, name);
        assert_eq!(p.status, "Pending", "{name}");
        assert_eq!(p.ready, (0, 1), "{name}");
        assert_eq!(p.containers, [ctr("main", false)], "{name}");
    }
}

#[test]
fn init_containers_do_not_count() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    let p = pod(&pods, "init-pod");
    assert_eq!(p.containers, [ctr("main", true)]);
    assert_eq!(p.ready, (1, 1));
    assert_eq!(p.status, "Running");
}

#[test]
fn status_rules() {
    let pods = parse_pods(PODS.as_bytes()).unwrap();
    let status = |name: &str| pod(&pods, name).status.clone();
    assert_eq!(status("old"), "Terminating");
    assert_eq!(status("crash"), "CrashLoopBackOff");
    assert_eq!(status("crash-between"), "Error");
    assert_eq!(status("pull"), "ImagePullBackOff");
    assert_eq!(status("job-x"), "Completed");
    assert_eq!(pod(&pods, "job-x").ready, (0, 1));
    assert_eq!(pod(&pods, "job-x").containers, [ctr("main", false)]);
}

#[test]
fn parses_a_single_pod() {
    let p = parse_pod(SINGLE_POD.as_bytes()).unwrap();
    assert_eq!(p.name, "api");
    assert_eq!(p.containers, [ctr("app", false), ctr("sidecar", true)]);
    assert_eq!(p.status, "CrashLoopBackOff");
}

#[test]
fn classify_recognises_kubectl_errors() {
    assert_eq!(
        classify("sudo: a password is required\n"),
        K8sError::SudoPassword
    );
    assert_eq!(
        classify(
            "sudo: a terminal is required to read the password; either use the -S option to read from standard input or configure an askpass helper\n"
        ),
        K8sError::SudoPassword
    );
    for line in [
        "sudo: kubectl: command not found",
        "bash: kubectl: command not found",
        "bash: line 1: kubectl: command not found",
        "sh: kubectl: not found",
        "env: can't execute 'kubectl': No such file or directory",
    ] {
        assert_eq!(classify(line), K8sError::NotFound, "{line}");
    }
    assert_eq!(
        classify(
            "error: error loading config file \"/etc/rancher/k3s/k3s.yaml\": open /etc/rancher/k3s/k3s.yaml: permission denied\n"
        ),
        K8sError::KubeconfigUnreadable
    );
    for line in [
        "Error in configuration: context was not found for specified context: nope",
        "error: cannot locate context nope",
        "error: current-context must exist in order to minify",
        "error: context \"nope\" does not exist",
        "error: no context exists with the name: \"nope\"",
    ] {
        assert_eq!(classify(line), K8sError::ContextNotFound, "{line}");
    }
    assert_eq!(
        classify(
            "Error in configuration: \n* context was not found for specified context: nope\n* cluster has no server defined\n"
        ),
        K8sError::ContextNotFound
    );
    assert_eq!(classify(REFUSED), K8sError::Unreachable);
    assert_eq!(
        classify("Unable to connect to the server: context deadline exceeded\n"),
        K8sError::Unreachable
    );
    assert_eq!(
        classify(
            "The connection to the server localhost:8080 was refused - did you specify the right host or port?\n"
        ),
        K8sError::Unreachable
    );
    assert_eq!(
        classify("error: You must be logged in to the server (Unauthorized)\n"),
        K8sError::Unauthorized
    );
    assert_eq!(
        classify(FORBIDDEN_NS),
        K8sError::Forbidden("namespaces is forbidden: User \"system:serviceaccount:helix-probe:restricted\" cannot list resource \"namespaces\" in API group \"\" at the cluster scope".into())
    );
    assert_eq!(
        classify("Error from server (NotFound): pods \"tmp-del\" not found\n"),
        K8sError::PodNotFound
    );
    for line in [
        "error: container nosuch is not valid for pod alpine-pod out of: main",
        "error: cannot exec into a container in a completed pod; current phase is Succeeded",
        "error: unable to upgrade connection: container not found (\"main\")",
    ] {
        assert_eq!(classify(line), K8sError::ContainerNotRunning, "{line}");
    }
}

#[test]
fn classify_skips_exit_lines_and_klog_noise_for_the_message() {
    assert_eq!(
        classify("oops\ncommand terminated with exit code 2\n"),
        K8sError::Other("oops".into())
    );
    assert_eq!(
        classify("command terminated with exit code 2\n"),
        K8sError::Other("kubectl failed without a message".into())
    );
    assert_eq!(
        classify("E1207 22:18:11.358422   37440 memcache.go:265] noise\nerror: something new\n"),
        K8sError::Other("error: something new".into())
    );
    assert_eq!(
        classify(""),
        K8sError::Other("kubectl failed without a message".into())
    );
    // Program output that only mentions kubectl phrases mid-line is not kubectl's.
    assert_eq!(
        classify("grep: Unable to connect to the server: No such file or directory\n"),
        K8sError::Other("grep: Unable to connect to the server: No such file or directory".into())
    );
}

#[test]
fn exec_failure_finds_a_missing_shell_at_exit_1_and_126() {
    assert_eq!(exec_failure(&out(1, "", NO_SH)), Some(K8sError::NoShell));
    // Other runtimes: the runtime's message on stdout or stderr, and exit 126.
    let oci = "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown\n";
    assert_eq!(
        exec_failure(&out(126, oci, "command terminated with exit code 126\n")),
        Some(K8sError::NoShell)
    );
    assert_eq!(exec_failure(&out(126, "", oci)), Some(K8sError::NoShell));
    // With another exit code stdout is file data, never an error.
    assert_eq!(
        exec_failure(&out(1, oci, "command terminated with exit code 1\n")),
        None
    );
}

#[test]
fn exec_failure_maps_kubectl_errors_and_leaves_the_rest() {
    assert_eq!(
        exec_failure(&out(
            1,
            "",
            "Error from server (NotFound): pods \"web\" not found\n"
        )),
        Some(K8sError::PodNotFound)
    );
    assert_eq!(
        exec_failure(&out(
            1,
            "",
            "error: unable to upgrade connection: container not found (\"main\")\n"
        )),
        Some(K8sError::ContainerNotRunning)
    );
    assert_eq!(
        exec_failure(&out(
            1,
            "",
            "cat: can't open '/nope': No such file or directory\ncommand terminated with exit code 1\n"
        )),
        None
    );
    assert_eq!(
        exec_failure(&out(
            2,
            "",
            "grep: Unable to connect to the server: No such file or directory\ncommand terminated with exit code 2\n"
        )),
        None
    );
    assert_eq!(exec_failure(&out(0, "", NO_SH)), None);
    assert_eq!(
        exec_failure(&Output {
            status: None,
            stdout: vec![],
            stderr: NO_SH.as_bytes().to_vec()
        }),
        None
    );
}

#[tokio::test]
async fn contexts_with_fake_host() {
    let k = Kubectl::default();
    let host = FakeHost::new();
    host.reply(&strs(&contexts_argv(&k)), ok(CONFIG_VIEW));
    assert_eq!(contexts(&host, &k).await.unwrap().len(), 3);
    // No kubectl at all (the OS can't find the program).
    assert_eq!(
        contexts(&FakeHost::new(), &k).await,
        Err(K8sError::NotFound)
    );
}

#[tokio::test]
async fn namespaces_list_or_hide_on_forbidden() {
    let restricted = Kubectl {
        context: Some("kind-helix-restricted".into()),
        sudo: false,
    };
    let host = FakeHost::new();
    host.reply(&strs(&minify_argv(&restricted)), ok(MINIFY_RESTRICTED));
    host.reply(
        &strs(&namespaces_argv(&restricted)),
        fail(1, EMPTY_LIST, FORBIDDEN_NS),
    );
    assert_eq!(
        namespaces(&host, &restricted).await.unwrap(),
        Namespaces {
            listed: None,
            context_namespace: "helix-probe".into()
        }
    );

    let plain = Kubectl::default();
    let host = FakeHost::new();
    host.reply(&strs(&minify_argv(&plain)), ok(MINIFY_PLAIN));
    host.reply(&strs(&namespaces_argv(&plain)), ok(NS_LIST));
    assert_eq!(
        namespaces(&host, &plain).await.unwrap(),
        Namespaces {
            listed: Some(vec![
                "default".into(),
                "helix-probe".into(),
                "kube-system".into()
            ]),
            context_namespace: "default".into()
        }
    );

    let host = FakeHost::new();
    host.reply(&strs(&minify_argv(&plain)), ok(MINIFY_PLAIN));
    host.reply(
        &strs(&namespaces_argv(&plain)),
        fail(
            1,
            EMPTY_LIST,
            "error: You must be logged in to the server (Unauthorized)\n",
        ),
    );
    assert_eq!(namespaces(&host, &plain).await, Err(K8sError::Unauthorized));
}

#[tokio::test]
async fn namespaces_of_an_unknown_context() {
    let nope = Kubectl {
        context: Some("nope".into()),
        sudo: false,
    };
    let host = FakeHost::new();
    host.reply(
        &strs(&minify_argv(&nope)),
        fail(1, "", "error: cannot locate context nope\n"),
    );
    assert_eq!(
        namespaces(&host, &nope).await,
        Err(K8sError::ContextNotFound)
    );
    // The namespaces were never asked for.
    assert_eq!(host.calls().len(), 1);
}

#[tokio::test]
async fn pods_and_failures_with_fake_host() {
    let k = Kubectl::default();
    let host = FakeHost::new();
    host.reply(&strs(&pods_argv(&k, "web")), ok(PODS));
    assert_eq!(pods(&host, &k, "web").await.unwrap().len(), 11);

    let host = FakeHost::new();
    host.reply(&strs(&pods_argv(&k, "web")), FakeReply::Timeout);
    assert_eq!(pods(&host, &k, "web").await, Err(K8sError::Timeout));

    // Over SSH a missing kubectl is exit 127 from the remote shell.
    let host = FakeHost::new();
    host.reply(
        &strs(&pods_argv(&k, "web")),
        fail(127, "", "bash: kubectl: command not found\n"),
    );
    assert_eq!(pods(&host, &k, "web").await, Err(K8sError::NotFound));

    let sudo = Kubectl {
        context: None,
        sudo: true,
    };
    let host = FakeHost::new();
    host.reply(
        &strs(&pods_argv(&sudo, "web")),
        fail(1, "", "sudo: a password is required\n"),
    );
    assert_eq!(pods(&host, &sudo, "web").await, Err(K8sError::SudoPassword));
}

#[tokio::test]
async fn pod_check_with_fake_host() {
    let k = Kubectl::default();
    let host = FakeHost::new();
    host.reply(&strs(&pod_argv(&k, "web", "api")), ok(SINGLE_POD));
    assert_eq!(pod_check(&host, &k, "web", "api", "sidecar").await, Ok(()));
    assert_eq!(
        pod_check(&host, &k, "web", "api", "app").await,
        Err(K8sError::ContainerNotRunning)
    );
    assert_eq!(
        pod_check(&host, &k, "web", "api", "nope").await,
        Err(K8sError::ContainerNotRunning)
    );
    host.reply(
        &strs(&pod_argv(&k, "web", "gone")),
        fail(
            1,
            "",
            "Error from server (NotFound): pods \"gone\" not found\n",
        ),
    );
    assert_eq!(
        pod_check(&host, &k, "web", "gone", "app").await,
        Err(K8sError::PodNotFound)
    );
}
