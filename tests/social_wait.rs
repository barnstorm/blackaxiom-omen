use omen::{
    CondExpr, ContentPack, DomainConfig, GraphDef, NodeDef, NodeKind, OmenDomain, OutcomeDef,
    ReferenceNarrativeWorld, RoleDef, RoleMode, TriBool,
};
use std::collections::BTreeMap;
use std::time::Instant;

#[test]
#[ignore = "release diagnostic for sleeping stories"]
fn one_trust_change_among_unrelated_pairs() {
    for pairs in [100, 1000, 10000] {
        let mut world = ReferenceNarrativeWorld::new("world:social");
        let mut pack = ContentPack::new("example:roles", "1");
        let mut graph = GraphDef::new("example:wait", 1);
        let mut node = NodeDef::new("example:ready", "arc", NodeKind::Observe);
        for name in ["example:giver", "example:receiver"] {
            let mut role = RoleDef::dynamic(name, "person");
            role.mode = RoleMode::Context(name.into());
            role.require_available = true;
            role.replacement_allowed = false;
            graph.add_role(role);
            node.roles.push(name.into());
        }
        node.eligibility = CondExpr::RelationshipAtLeast {
            source_role: "example:giver".into(),
            target_role: "example:receiver".into(),
            dimension: "example:trust".into(),
            min_value: 60,
        };
        node.outcomes = vec![OutcomeDef {
            id: "done".into(),
            when: CondExpr::Lit(TriBool::True),
            order: Some(1),
            effects: vec![],
        }];
        graph.add_node(node);
        graph.completion_condition = CondExpr::Lit(TriBool::False);
        pack.add_graph(graph);
        let mut dom = OmenDomain::create_domain(
            DomainConfig::new("dom:watch", "world:social", 1),
            pack,
            &world.capabilities,
        )
        .unwrap();
        let mut watched = String::new();
        for i in 0..pairs {
            let a = format!("person:a{i}");
            let b = format!("person:b{i}");
            world.add_entity(&a, "person", true);
            world.add_entity(&b, "person", true);
            world.set_relationship(&a, &b, "example:trust", 0);
            let instance = dom
                .instantiate_graph(
                    "example:wait",
                    BTreeMap::from([
                        ("example:giver".into(), a.into()),
                        ("example:receiver".into(), b.into()),
                    ]),
                    &format!("start:{i}"),
                )
                .unwrap();
            if i == 51 {
                watched = instance;
            }
        }
        assert_eq!(
            dom.process_epoch(&world, 64).unwrap().occurrences_selected,
            0
        );
        let mut samples = vec![];
        let mut idle = 0;
        for _ in 0..20 {
            world.advance_tick(1);
            let start = Instant::now();
            assert_eq!(
                dom.process_epoch(&world, 64).unwrap().occurrences_selected,
                0
            );
            samples.push(start.elapsed().as_micros());
            idle += dom.last_epoch_work().nodes_evaluated;
        }
        samples.sort();
        world.set_relationship("person:a51", "person:b51", "example:trust", 60);
        assert_eq!(
            dom.process_epoch(&world, 64).unwrap().occurrences_selected,
            1
        );
        let selected = dom.instances[watched.as_str()]
            .occurrences
            .values()
            .next()
            .unwrap();
        assert_eq!(selected.bindings["example:giver"][0], "person:a51");
        assert_eq!(selected.bindings["example:receiver"][0], "person:b51");
        eprintln!(
            "pairs={pairs} idle_evals_20={idle} idle_median_us={} changed_evals={}",
            (samples[9] + samples[10]) / 2,
            dom.last_epoch_work().nodes_evaluated
        );
    }
}
