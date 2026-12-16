use rsukt_core::{GraphEdge, GraphNode};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

const RAW_GRAPH_JSONL: &str = include_str!("../../../datasets/graph_knowledge.jsonl");

#[derive(Debug, Deserialize)]
struct RawGraphLine {
    kind: String,
    id: Option<String>,
    label: Option<String>,
    #[serde(rename = "type")]
    node_type: Option<String>,
    department: Option<String>,
    source: Option<String>,
    target: Option<String>,
    relation: Option<String>,
    reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphTraversalResult {
    pub query: String,
    pub matched_nodes: Vec<GraphNode>,
    pub triples: Vec<String>,
    pub contraindication_alerts: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct KnowledgeGraphEngine {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl Default for KnowledgeGraphEngine {
    fn default() -> Self {
        Self::load_bundled()
    }
}

impl KnowledgeGraphEngine {
    pub fn load_bundled() -> Self {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut seen_nodes = HashSet::new();
        let mut next_edge_id = 1_i64;

        for line in RAW_GRAPH_JSONL.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(item) = serde_json::from_str::<RawGraphLine>(trimmed) {
                match item.kind.as_str() {
                    "node" => {
                        if let (Some(id), Some(label), Some(node_type)) =
                            (item.id, item.label, item.node_type)
                        {
                            if seen_nodes.insert(id.clone()) {
                                nodes.push(GraphNode {
                                    id,
                                    label,
                                    node_type,
                                    department: item.department.unwrap_or_else(|| "Umum".into()),
                                });
                            }
                        }
                    }
                    "edge" => {
                        if let (Some(source), Some(target), Some(relation)) =
                            (item.source, item.target, item.relation)
                        {
                            edges.push(GraphEdge {
                                id: next_edge_id,
                                source,
                                target,
                                relation,
                                reason: item.reason.unwrap_or_default(),
                            });
                            next_edge_id += 1;
                        }
                    }
                    _ => {}
                }
            }
        }

        if nodes.is_empty() {
            return Self::fallback_seed();
        }
        Self { nodes, edges }
    }

    fn fallback_seed() -> Self {
        let nodes = vec![
            GraphNode {
                id: "DIS:Asma_Bronkial".into(),
                label: "Asma Bronkial".into(),
                node_type: "DISEASE".into(),
                department: "Pulmonologi".into(),
            },
            GraphNode {
                id: "MED:Propranolol".into(),
                label: "Propranolol (Beta-Blocker Non-Selektif)".into(),
                node_type: "DRUG".into(),
                department: "Kardiologi".into(),
            },
            GraphNode {
                id: "DIS:STEMI".into(),
                label: "Infark Miokard Akut (STEMI)".into(),
                node_type: "DISEASE".into(),
                department: "Kardiologi".into(),
            },
        ];
        let edges = vec![GraphEdge {
            id: 1,
            source: "DIS:Asma_Bronkial".into(),
            target: "MED:Propranolol".into(),
            relation: "CONTRAINDICATES".into(),
            reason: "Blokade reseptor beta-2 memicu bronkospasme fatal".into(),
        }];
        Self { nodes, edges }
    }

    pub fn traverse(&self, entity_query: &str, max_hops: usize) -> GraphTraversalResult {
        let q_low = entity_query.to_lowercase();
        let node_map: HashMap<&str, &GraphNode> =
            self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

        let mut seeds: Vec<&GraphNode> = self
            .nodes
            .iter()
            .filter(|n| {
                let lbl = n.label.to_lowercase();
                let id_l = n.id.to_lowercase();
                q_low.split_whitespace().any(|tok| {
                    tok.len() >= 3 && (lbl.contains(tok) || id_l.contains(tok))
                }) || lbl.contains(&q_low)
            })
            .collect();

        if seeds.is_empty() {
            return GraphTraversalResult {
                query: entity_query.to_string(),
                matched_nodes: Vec::new(),
                triples: Vec::new(),
                contraindication_alerts: Vec::new(),
            };
        }
        seeds.truncate(6);

        let mut visited: HashSet<String> = seeds.iter().map(|n| n.id.clone()).collect();
        let mut queue: VecDeque<(String, usize)> =
            seeds.iter().map(|n| (n.id.clone(), 0)).collect();
        let mut triples = Vec::new();
        let mut contra_alerts = Vec::new();
        let mut seen_edges = HashSet::new();

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_hops {
                continue;
            }
            for e in &self.edges {
                let neighbor = if e.source == cur {
                    Some(&e.target)
                } else if e.target == cur {
                    Some(&e.source)
                } else {
                    None
                };

                if let Some(nb_id) = neighbor {
                    if seen_edges.insert(e.id) {
                        let src_lbl = node_map
                            .get(e.source.as_str())
                            .map(|n| n.label.as_str())
                            .unwrap_or(&e.source);
                        let dst_lbl = node_map
                            .get(e.target.as_str())
                            .map(|n| n.label.as_str())
                            .unwrap_or(&e.target);
                        let triple =
                            format!("{} -[{}]-> {} ({})", src_lbl, e.relation, dst_lbl, e.reason);
                        if e.relation == "CONTRAINDICATES" {
                            contra_alerts.push(triple.clone());
                        }
                        triples.push(triple);
                    }
                    if visited.insert(nb_id.clone()) {
                        queue.push_back((nb_id.clone(), depth + 1));
                    }
                }
            }
        }

        let matched_nodes = visited
            .iter()
            .filter_map(|id| node_map.get(id.as_str()).map(|n| (*n).clone()))
            .collect();

        GraphTraversalResult {
            query: entity_query.to_string(),
            matched_nodes,
            triples,
            contraindication_alerts: contra_alerts,
        }
    }

    pub fn extract_reasoning_triples(&self, query: &str, mode: &str) -> Vec<String> {
        let hops = if mode == "thinking" { 2 } else { 1 };
        let limit = if mode == "thinking" { 8 } else { 3 };
        let mut res = self.traverse(query, hops).triples;
        res.truncate(limit);
        res
    }
}
