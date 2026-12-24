//! `hgem map` (feature `docmap`): works out the map of documents and stores it in the place of
//! the one before. It needs no model, because it goes by the vectors the library has.

use anyhow::Context;

use hiddengems_core::config::Config;
use hiddengems_core::map::{self, MapOptions};
use hiddengems_core::store::Store;

/// Runs `hgem map`; returns the process exit code.
pub fn run(config: &Config, json: bool, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let store = Store::open(config.db_path()).context("opening the index")?;
    let options = MapOptions::from(&config.map);
    let map = map::build(&store, &options).context("building the document map")?;
    map.persist(&store).context("persisting the document map")?;

    // Documents the map could not see (no live chunks at all).
    let total_documents: u64 = store
        .source_counts()
        .context("counting documents")?
        .iter()
        .map(|(_, count)| count)
        .sum();
    let skipped = total_documents.saturating_sub(map.points.len() as u64);

    if json {
        let payload = serde_json::json!({
            "embedding_model_id": map.embedding_model_id,
            "documents": map.points.iter().map(|point| {
                serde_json::json!({
                    "document_id": point.document_id,
                    "document_name": point.document_name,
                    "x": point.proj[0],
                    "y": point.proj[1],
                    "z": point.proj[2],
                    "cluster": map.clusters[point.cluster as usize].label,
                })
            }).collect::<Vec<_>>(),
            "clusters": (1u32..).zip(&map.clusters).map(|(id, cluster)| {
                serde_json::json!({
                    "cluster_id": id,
                    "label": cluster.label,
                    "size": cluster.members.len(),
                    "radius": cluster.radius,
                })
            }).collect::<Vec<_>>(),
            "edges": map.edges.iter().map(|edge| {
                serde_json::json!({
                    "source": edge.source_document_id,
                    "target": edge.target_document_id,
                    "similarity": edge.similarity,
                })
            }).collect::<Vec<_>>(),
        });
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&payload).context("serializing the map")?
        )
        .context("writing the map")?;
        return Ok(0);
    }

    writeln!(
        out,
        "documents mapped: {} (skipped {} without live chunks)",
        map.points.len(),
        skipped
    )
    .context("writing the map summary")?;
    writeln!(
        out,
        "model:            {}",
        if map.embedding_model_id.is_empty() {
            "(empty index)"
        } else {
            &map.embedding_model_id
        }
    )
    .context("writing the map summary")?;
    writeln!(out, "clusters:         {}", map.clusters.len()).context("writing the map summary")?;
    for cluster in &map.clusters {
        writeln!(out, "  {} radius {:.3}", cluster.label, cluster.radius)
            .context("writing the map summary")?;
    }
    writeln!(
        out,
        "edges:            {} above {:.2}",
        map.edges.len(),
        config.map.edge_min_similarity
    )
    .context("writing the map summary")?;
    Ok(0)
}
