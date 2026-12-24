//! The links through which other resources point at a resource, derived from the authorization model.

use std::collections::HashMap;

use openfga_client::client::AuthorizationModel;
use openfga_client::client::relation_reference::RelationOrWildcard;

/// A relation through which other resources point at a resource: tuples `<object_type>:<x>#<relation>@<type>:<id>`,
/// or `...@<type>:<id>#<user_relation>` when the model relates a userset (e.g. `[team#member]`). This template's only
/// one is a todo's `parent_list`, pointing at its `todo_list`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ChildLink {
    pub object_type: String,
    pub relation: String,
    pub user_relation: Option<String>,
}

impl ChildLink {
    /// The read filter's user for `object` (`type:id`), the resource the links point at.
    pub fn user(&self, object: &str) -> String {
        match &self.user_relation {
            Some(relation) => format!("{object}#{relation}"),
            None => object.to_owned(),
        }
    }
}

/// The [`ChildLink`]s of each type in `model`, keyed by the type they point at: for every relation, each type it may
/// relate directly (its `directly_related_user_types`), except wildcards (`type:*`), which name no resource. So the
/// model is the only place links are declared, and a new one is cleaned up without code changes.
pub(super) fn child_links(model: &AuthorizationModel) -> HashMap<String, Vec<ChildLink>> {
    let mut links: HashMap<String, Vec<ChildLink>> = HashMap::new();
    for definition in &model.type_definitions {
        let Some(metadata) = &definition.metadata else {
            continue;
        };
        for (relation, relation_metadata) in &metadata.relations {
            for reference in &relation_metadata.directly_related_user_types {
                let user_relation = match &reference.relation_or_wildcard {
                    Some(RelationOrWildcard::Wildcard(_)) => continue,
                    Some(RelationOrWildcard::Relation(r)) if !r.is_empty() => Some(r.clone()),
                    _ => None,
                };
                links.entry(reference.r#type.clone()).or_default().push(ChildLink {
                    object_type: definition.r#type.clone(),
                    relation: relation.clone(),
                    user_relation,
                });
            }
        }
    }
    for type_links in links.values_mut() {
        type_links.sort();
        type_links.dedup();
    }
    links
}

#[cfg(test)]
mod tests {
    use openfga_client::client::relation_reference::RelationOrWildcard;
    use openfga_client::client::{Metadata, RelationMetadata, RelationReference, TypeDefinition, Wildcard};

    use super::*;

    fn reference(r#type: &str, relation_or_wildcard: Option<RelationOrWildcard>) -> RelationReference {
        RelationReference {
            r#type: r#type.to_owned(),
            relation_or_wildcard,
            ..RelationReference::default()
        }
    }

    fn direct(r#type: &str) -> RelationReference {
        reference(r#type, None)
    }

    fn definition(name: &str, relations: &[(&str, Vec<RelationReference>)]) -> TypeDefinition {
        TypeDefinition {
            r#type: name.to_owned(),
            metadata: (!relations.is_empty()).then(|| Metadata {
                relations: relations
                    .iter()
                    .map(|(relation, references)| {
                        (
                            (*relation).to_owned(),
                            RelationMetadata {
                                directly_related_user_types: references.clone(),
                                ..RelationMetadata::default()
                            },
                        )
                    })
                    .collect(),
                ..Metadata::default()
            }),
            ..TypeDefinition::default()
        }
    }

    fn link(object_type: &str, relation: &str, user_relation: Option<&str>) -> ChildLink {
        ChildLink {
            object_type: object_type.to_owned(),
            relation: relation.to_owned(),
            user_relation: user_relation.map(str::to_owned),
        }
    }

    /// This template's model, plus a self-referencing folder and a doc shared with users, everyone and team members.
    fn model() -> AuthorizationModel {
        AuthorizationModel {
            type_definitions: vec![
                definition("user", &[]),
                definition("team", &[("member", vec![direct("user")])]),
                definition(
                    "todo_list",
                    &[("owner", vec![direct("user")]), ("viewer", vec![direct("user")])],
                ),
                definition("todo", &[("parent_list", vec![direct("todo_list")])]),
                definition("folder", &[("parent", vec![direct("folder")])]),
                definition(
                    "doc",
                    &[(
                        "viewer",
                        vec![
                            direct("user"),
                            reference("user", Some(RelationOrWildcard::Wildcard(Wildcard {}))),
                            reference("team", Some(RelationOrWildcard::Relation("member".to_owned()))),
                        ],
                    )],
                ),
            ],
            ..AuthorizationModel::default()
        }
    }

    #[test]
    fn a_lists_links_are_its_todos_parent_list() {
        assert_eq!(
            child_links(&model())["todo_list"],
            vec![link("todo", "parent_list", None)]
        );
    }

    #[test]
    fn nothing_points_at_a_todo() {
        assert!(!child_links(&model()).contains_key("todo"));
    }

    #[test]
    fn a_self_referencing_relation_links_a_type_to_itself() {
        assert_eq!(child_links(&model())["folder"], vec![link("folder", "parent", None)]);
    }

    #[test]
    fn a_userset_reference_reads_the_resources_userset() {
        let team = &child_links(&model())["team"];
        assert_eq!(team, &vec![link("doc", "viewer", Some("member"))]);
        assert_eq!(team[0].user("team:t1"), "team:t1#member");
        assert_eq!(link("todo", "parent_list", None).user("todo_list:l1"), "todo_list:l1");
    }

    #[test]
    fn a_wildcard_names_no_resource() {
        assert_eq!(
            child_links(&model())["user"],
            vec![
                link("doc", "viewer", None),
                link("team", "member", None),
                link("todo_list", "owner", None),
                link("todo_list", "viewer", None),
            ]
        );
    }
}
