// SPDX-License-Identifier: Apache-2.0

#![cfg(feature = "deep-capture")]

use fragcap::deep_capture::{
    BypassDecisionOutcome, BypassPolicy, LaunchCase, LauncherProxyExposure, LoopbackEndpoint,
    PreparedTarget, RouteValueSource, RoutingAvailability, RoutingPlan, RoutingStrategyKind,
};

fn plan(inputs: &[String]) -> RoutingPlan {
    RoutingPlan::child_environment(
        LoopbackEndpoint::new("127.0.0.1:8080".parse().unwrap()).unwrap(),
        inputs,
    )
    .unwrap()
}

#[test]
fn every_strategy_is_declared_but_only_available_ones_can_authorize() {
    let available = plan(&[]);
    assert_eq!(available.strategy, RoutingStrategyKind::ChildEnvironment);
    assert_eq!(available.availability, RoutingAvailability::Implemented);
    assert!(available.validate().is_ok());

    let future = RoutingPlan::planned(RoutingStrategyKind::TargetConfiguration);
    assert_eq!(future.availability, RoutingAvailability::Planned);
    assert!(future.validate().is_err());
}

#[test]
fn child_routing_owns_proxy_bypass_and_infrastructure() {
    let plan = plan(&[".example.com".to_string()]);
    for name in ["NO_PROXY", "no_proxy"] {
        let no_proxy = plan
            .effects
            .iter()
            .find(|effect| effect.destination == name)
            .expect("child routing owns proxy bypass");
        assert_eq!(no_proxy.scope, "managed-child-only");
        assert_eq!(
            no_proxy.value,
            RouteValueSource::Literal(".example.com,127.0.0.1:8080".to_string())
        );
    }
}

#[test]
fn child_routing_uses_distinct_http_and_proxy_resolved_socks_values() {
    let plan = plan(&[]);
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        assert_eq!(
            plan.effects
                .iter()
                .find(|effect| effect.destination == name)
                .expect("HTTP route is declared")
                .value,
            RouteValueSource::SessionProxyUrl
        );
    }
    for name in ["ALL_PROXY", "all_proxy"] {
        assert_eq!(
            plan.effects
                .iter()
                .find(|effect| effect.destination == name)
                .expect("SOCKS route is declared")
                .value,
            RouteValueSource::SessionSocks5hUrl
        );
    }
}

#[test]
fn direct_socket_decisions_use_only_the_original_ip_and_port() {
    let listener = "127.0.0.1:8080".parse().unwrap();
    let rules = ["192.0.2.1:443,198.51.100.0/24,[2001:db8::1]:53,2001:db8:2::/48".into()];
    BypassPolicy::validate_direct_inputs(&rules).unwrap();
    let policy = BypassPolicy::parse(listener, &rules).unwrap();
    for (address, rule) in [
        ("192.0.2.1:443", "192.0.2.1:443"),
        ("[::ffff:192.0.2.1]:443", "192.0.2.1:443"),
        ("198.51.100.255:1", "198.51.100.0/24"),
        ("[2001:db8::1]:53", "[2001:db8::1]:53"),
        ("[2001:db8:2:ffff::1]:80", "2001:db8:2::/48"),
    ] {
        let decision = policy.decide_socket(address.parse().unwrap());
        assert_eq!(decision.outcome, BypassDecisionOutcome::Bypassed);
        assert_eq!(decision.authority, "operator-policy");
        assert_eq!(decision.matching_rule.as_deref(), Some(rule));
    }
    for other in [
        "192.0.2.1:444",
        "198.51.101.0:1",
        "[2001:db8::1]:54",
        "[2001:db8:3::1]:80",
    ] {
        assert_eq!(
            policy.decide_socket(other.parse().unwrap()).outcome,
            BypassDecisionOutcome::Proxied
        );
    }
    assert_eq!(
        policy
            .decide_socket("[::ffff:127.0.0.1]:8080".parse().unwrap())
            .outcome,
        BypassDecisionOutcome::Infrastructure
    );
    assert!(BypassPolicy::parse(listener, &["127.0.0.0/8".into()]).is_err());
    let names = BypassPolicy::parse(listener, &[".2.1".into()]).unwrap();
    assert_eq!(
        names.decide("test.2.1", 443).outcome,
        BypassDecisionOutcome::Bypassed
    );
    assert_eq!(
        names
            .decide_socket("192.0.2.1:443".parse().unwrap())
            .outcome,
        BypassDecisionOutcome::Proxied
    );
}

#[test]
fn direct_plans_refuse_hostname_rules_in_every_launcher_mode() {
    let target = PreparedTarget {
        id: 7,
        handle: "game".into(),
        launch_case: LaunchCase::DirectExeCold,
    };
    let listener = LoopbackEndpoint::new("127.0.0.1:8080".parse().unwrap()).unwrap();
    for name in ["example.org", ".example.org:443", ".2.1"] {
        let rules = [format!("192.0.2.1:443,{name}")];
        assert!(BypassPolicy::validate_direct_inputs(&rules).is_err());
        let child = RoutingPlan::child_environment(listener, &rules).unwrap();
        for exposure in [
            LauncherProxyExposure::Native,
            LauncherProxyExposure::SocksOnly,
            LauncherProxyExposure::HttpAndSocks,
        ] {
            let refusal = RoutingPlan::selected(listener, &rules, &target, exposure, true)
                .expect_err("a direct endpoint cannot prove a requested hostname");
            assert_eq!(refusal.code, "proxy-bypass-invalid");
            assert!(refusal.detail.contains("IP"));
        }
        assert!(child.with_direct_socket(&target).is_err());
    }
}

#[test]
fn game_first_route_matrix_keeps_every_launcher_native() {
    let endpoint = LoopbackEndpoint::new("127.0.0.1:8080".parse().unwrap()).unwrap();
    for (index, launch_case) in [
        LaunchCase::DirectExeCold,
        LaunchCase::SteamProtocolCold,
        LaunchCase::PublisherLauncherCold,
    ]
    .into_iter()
    .enumerate()
    {
        let target = PreparedTarget {
            id: (index + 1) as i64,
            handle: format!("game-{index}"),
            launch_case,
        };
        let ordinary =
            RoutingPlan::selected(endpoint, &[], &target, LauncherProxyExposure::Native, true)
                .unwrap();
        assert!(ordinary.effects.is_empty());
        assert_eq!(ordinary.strategy, RoutingStrategyKind::DirectSocket);
        assert_eq!(
            ordinary.direct_socket.as_ref().unwrap().target_id,
            target.id
        );
        let advanced = RoutingPlan::selected(
            endpoint,
            &[],
            &target,
            LauncherProxyExposure::SocksOnly,
            true,
        )
        .unwrap();
        assert_eq!(advanced.direct_socket, ordinary.direct_socket);
        assert!(advanced.effects.iter().any(|effect| {
            effect.destination == "HTTP_PROXY" && effect.value == RouteValueSource::Remove
        }));
        assert!(advanced.effects.iter().any(|effect| {
            effect.destination == "ALL_PROXY" && effect.value == RouteValueSource::SessionSocks5hUrl
        }));
        assert!(!advanced.effects.iter().any(|effect| {
            effect.value == RouteValueSource::SessionProxyUrl
                || effect.value == RouteValueSource::SessionProxyAuthorization
        }));
    }
}
