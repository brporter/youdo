use sqlx::{PgConnection, PgPool};

use super::protocol::Result;

pub(super) async fn run(pool: &PgPool) -> Result<()> {
    // Commit between batches so a backlog cannot hold the maintenance lock.
    const MAX_BATCHES: usize = 10;
    for _ in 0..MAX_BATCHES {
        if batch(pool).await? < BATCH_SIZE {
            break;
        }
    }
    Ok(())
}

const BATCH_SIZE: i64 = 20;

async fn batch(pool: &PgPool) -> Result<i64> {
    let mut tx = pool.begin().await?;
    if super::access::maintenance(&mut tx, super::access::Intent::Write).await? {
        return Ok(0);
    }
    let sync_reads = sqlx::query(
        "DELETE FROM sync_reads WHERE id IN (SELECT id FROM sync_reads WHERE expires_at<=now()
        ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(BATCH_SIZE)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;
    let sync_uploads = sqlx::query(
        "DELETE FROM sync_uploads WHERE id IN (SELECT id FROM sync_uploads WHERE expires_at<=now()
        ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(BATCH_SIZE)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;
    let owners: Vec<i64> = sqlx::query_scalar("SELECT w.account_id FROM account_workspaces w JOIN (
        SELECT owner_id FROM workspace_changes WHERE deleted AND changed_at<now()-interval '90 days'
        UNION SELECT owner_id FROM list_changes WHERE removed AND changed_at<now()-interval '90 days'
        ) expired ON w.account_id=expired.owner_id ORDER BY w.account_id LIMIT 8 FOR UPDATE OF w SKIP LOCKED")
        .fetch_all(&mut *tx).await?;
    for owner in owners {
        trim(&mut tx, owner).await?;
    }
    tx.commit().await?;
    Ok(sync_reads.max(sync_uploads))
}

async fn trim(db: &mut PgConnection, owner: i64) -> Result<()> {
    sqlx::query("WITH removed AS (
            DELETE FROM workspace_changes c USING (
                SELECT kind,id FROM workspace_changes WHERE owner_id=$1 AND deleted
                AND changed_at<now()-interval '90 days' ORDER BY changed_at,kind,id LIMIT 500
            ) batch WHERE c.owner_id=$1 AND (c.kind,c.id)=(batch.kind,batch.id) RETURNING c.revision
        ) UPDATE account_workspaces SET floor_revision=greatest(floor_revision,(SELECT max(revision) FROM removed))
        WHERE account_id=$1").bind(owner).execute(&mut *db).await?;
    sqlx::query("WITH removed AS (
            DELETE FROM list_changes c USING (
                SELECT list_id,task_id FROM list_changes WHERE owner_id=$1 AND removed
                AND changed_at<now()-interval '90 days' ORDER BY changed_at,list_id,task_id LIMIT 500
            ) batch WHERE c.owner_id=$1 AND (c.list_id,c.task_id)=(batch.list_id,batch.task_id) RETURNING c.list_id,c.revision
        ), floors AS (SELECT list_id,max(revision) AS revision FROM removed GROUP BY list_id)
        UPDATE workspace_lists l SET floor_revision=greatest(l.floor_revision,floors.revision)
        FROM floors WHERE l.owner_id=$1 AND l.id=floors.list_id").bind(owner).execute(db).await?;
    Ok(())
}
