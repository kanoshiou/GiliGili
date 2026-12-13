use http::HeaderValue;
use std::num::NonZeroU64;

use app_core::interactive::{
    Choice, Destination, Graph, InteractiveVideo, Node, Question, Schedule, StartTime,
};
use serde::Deserialize;

use super::{Api, RequestError, SITE, links::Bvid};

#[derive(Deserialize)]
struct PlayerInfo {
    interaction: Option<Interaction>,
}

#[derive(Deserialize)]
struct Interaction {
    graph_version: Option<NonZeroU64>,
}

#[derive(Deserialize)]
struct WireNode {
    edge_id: NonZeroU64,
    #[serde(default)]
    title: String,
    edges: Option<Edges>,
    hidden_vars: Option<Vec<Variable>>,
}

#[derive(Deserialize)]
struct Edges {
    #[serde(default)]
    questions: Vec<WireQuestion>,
}

#[derive(Deserialize)]
struct WireQuestion {
    #[serde(rename = "type")]
    kind: u8,
    start_time: Option<i64>,
    start_time_r: Option<i64>,
    duration: Option<i64>,
    pause_video: Option<u8>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    choices: Vec<WireChoice>,
}

#[derive(Deserialize)]
struct WireChoice {
    id: u64,
    cid: u64,
    #[serde(default, rename = "option")]
    label: String,
    #[serde(default)]
    condition: String,
    #[serde(default)]
    native_action: String,
    is_hidden: Option<u8>,
    is_default: Option<u8>,
}

#[derive(Deserialize)]
struct Variable {
    id_v2: String,
    value: f64,
}

impl From<WireNode> for Node {
    fn from(node: WireNode) -> Self {
        let questions = node
            .edges
            .into_iter()
            .flat_map(|edges| edges.questions)
            .map(Question::from)
            .collect();
        let variables = node
            .hidden_vars
            .into_iter()
            .flatten()
            .map(|v| (v.id_v2, v.value))
            .collect();
        Self::new(node.title, questions, variables)
    }
}

impl From<WireQuestion> for Question {
    fn from(question: WireQuestion) -> Self {
        let length = question.duration.unwrap_or_default() as f64 / 1000.;
        let schedule = if question.kind == 4 {
            let start = question
                .start_time
                .filter(|time| *time != 0)
                .map(|time| StartTime::Absolute(time as f64 / 1000.))
                .or_else(|| {
                    question
                        .start_time_r
                        .map(|time| StartTime::FromEnd(time as f64 / 1000.))
                })
                .unwrap_or(StartTime::Absolute(0.));
            Schedule::MidVideo {
                start,
                length: (length > 0. && question.pause_video != Some(1)).then_some(length),
            }
        } else if length > 0. {
            Schedule::Countdown { length }
        } else {
            Schedule::End { automatic: question.kind == 0 }
        };
        Self {
            title: question.title,
            choices: question.choices.into_iter().map(Choice::from).collect(),
            schedule,
        }
    }
}

impl From<WireChoice> for Choice {
    fn from(choice: WireChoice) -> Self {
        Self {
            label: choice.label,
            condition: choice.condition,
            native_action: choice.native_action,
            destination: NonZeroU64::new(choice.id)
                .zip(NonZeroU64::new(choice.cid))
                .map(|(edge, cid)| Destination { edge, cid }),
            visible: choice.is_hidden != Some(1),
            is_default: choice.is_default == Some(1),
        }
    }
}

impl InteractiveVideo for Api {
    fn interaction(
        &self,
        bvid: Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<(Graph, Node), RequestError> {
        let referer = format!("{SITE}video/{bvid}/");
        let info: PlayerInfo = self.get(
            "/x/player/v2",
            &referer,
            &[("bvid", bvid.as_str()), ("cid", &cid.to_string())],
            cookie,
        )?;
        let version = info
            .interaction
            .and_then(|info| info.graph_version)
            .ok_or_else(|| RequestError::Unavailable("哔哩哔哩未提供此视频的互动剧情。".into()))?;
        let graph = Graph { bvid, version };
        let node = self.interaction_node(&graph, None, cookie)?;
        Ok((graph, node))
    }

    fn interaction_node(
        &self,
        graph: &Graph,
        edge: Option<NonZeroU64>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Node, RequestError> {
        let referer = format!("{SITE}video/{}/", graph.bvid);
        let version = graph.version.to_string();
        let edge_id = edge.map(|id| id.to_string());
        let mut query = vec![("bvid", graph.bvid.as_str()), ("graph_version", version.as_str())];
        if let Some(edge_id) = edge_id.as_deref() {
            query.push(("edge_id", edge_id));
        }
        let node: WireNode = self.get("/x/stein/edgeinfo_v2", &referer, &query, cookie)?;
        if edge.is_some_and(|edge| node.edge_id != edge) {
            return Err(RequestError::Retryable("哔哩哔哩返回了其他互动节点。".into()));
        }
        Ok(node.into())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use app_core::interactive::{Node, Question, Timing, Variables};

    use super::{WireNode, WireQuestion};

    #[test]
    fn chooses_eligible_destinations_using_the_values_from_this_run() {
        let root: Node = from_value::<WireNode>(json!({
            "edge_id": 1,
            "hidden_vars": [{ "id_v2": "$score", "value": 1 }],
            "edges": { "questions": [{
                "type": 1,
                "choices": [
                    { "id": 2, "cid": 20, "option": "捡起钥匙", "native_action": "$score=$score+2;$flag=1" },
                    { "id": 3, "cid": 30, "option": "离开" }
                ]
            }] }
        }))
        .unwrap().into();
        let mut variables = Variables::default();
        root.load_variables(&mut variables);
        let first = &root.questions()[0].choices[0];
        assert_eq!(first.label, "捡起钥匙");
        assert_eq!(first.destination().unwrap().cid.get(), 20);

        let branch: Node = from_value::<WireNode>(json!({
            "edge_id": 2,
            "hidden_vars": [{ "id_v2": "$score", "value": 1 }],
            "edges": { "questions": [{
                "type": 1,
                "choices": [
                    { "id": 3, "cid": 30, "condition": "$score>=2.00 && $flag==1" },
                    { "id": 4, "cid": 40, "condition": "$score<2.00", "is_default": 1 }
                ]
            }] }
        }))
        .unwrap()
        .into();
        let question = &branch.questions()[0];
        assert_eq!(question.default_choice(&variables), Some(1));
        let mut selected = first.apply(&variables).unwrap();
        branch.load_variables(&mut selected);
        assert_eq!(question.default_choice(&selected), Some(0));
        assert_eq!(question.choices(&selected).count(), 1);
    }

    #[test]
    fn interprets_end_choices_countdowns_and_mid_video_pauses() {
        let end: Question =
            from_value::<WireQuestion>(json!({ "type": 1, "duration": -1, "start_time_r": 300 }))
                .unwrap()
                .into();
        assert!(matches!(end.timing(10.), Timing::End { automatic: false }));
        let countdown: Question = from_value::<WireQuestion>(json!({ "type": 1, "duration": 2000 }))
            .unwrap()
            .into();
        assert!(matches!(countdown.timing(10.), Timing::Timed { start: 8., deadline: 10. }));
        let pause: Question = from_value::<WireQuestion>(
            json!({ "type": 4, "duration": 700, "pause_video": 1, "start_time_r": 3000 }),
        )
        .unwrap()
        .into();
        assert!(matches!(pause.timing(10.), Timing::Pause { start: 7. }));
    }
}
