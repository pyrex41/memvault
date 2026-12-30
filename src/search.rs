use crate::model::ParsedNote;
use anyhow::Result;
use std::path::Path;
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{Field, Schema, Value, STORED, STRING, TEXT};
use tantivy::snippet::SnippetGenerator;
use tantivy::{doc, Index, ReloadPolicy, TantivyDocument};

pub struct TantivyIndex {
    index: Index,
    f_id: Field,
    f_tier: Field,
    f_title: Field,
    f_body: Field,
    f_tags: Field,
}

impl TantivyIndex {
    fn build_schema() -> (Schema, Field, Field, Field, Field, Field) {
        let mut builder = Schema::builder();
        let f_id = builder.add_text_field("id", STRING | STORED);
        let f_tier = builder.add_text_field("tier", STRING | STORED);
        let f_title = builder.add_text_field("title", TEXT | STORED);
        let f_body = builder.add_text_field("body", TEXT | STORED);
        let f_tags = builder.add_text_field("tags", TEXT | STORED);
        (builder.build(), f_id, f_tier, f_title, f_body, f_tags)
    }

    pub fn open_or_create(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let (schema, f_id, f_tier, f_title, f_body, f_tags) = Self::build_schema();
        let index = if dir.join("meta.json").exists() {
            Index::open_in_dir(dir)?
        } else {
            Index::create_in_dir(dir, schema)?
        };
        Ok(Self {
            index,
            f_id,
            f_tier,
            f_title,
            f_body,
            f_tags,
        })
    }

    pub fn rebuild(&self, notes: &[ParsedNote]) -> Result<()> {
        self.index_notes(notes, true)
    }

    pub(crate) fn index_notes(&self, notes: &[ParsedNote], replace: bool) -> Result<()> {
        let mut writer = self.index.writer(50_000_000)?;
        if replace {
            writer.delete_all_documents()?;
        }
        for n in notes {
            if !replace {
                writer.delete_term(tantivy::Term::from_field_text(self.f_id, &n.id));
            }
            let tags_joined = n.tags.join(" ");
            writer.add_document(doc!(
                self.f_id => n.id.as_str(),
                self.f_tier => n.tier.as_str(),
                self.f_title => n.title.as_str(),
                self.f_body => n.body.as_str(),
                self.f_tags => tags_joined.as_str(),
            ))?;
        }
        writer.commit()?;
        Ok(())
    }

    pub fn search(&self, query_str: &str, limit: usize) -> Result<Vec<(String, f32, String)>> {
        let reader = self
            .index
            .reader_builder()
            .reload_policy(ReloadPolicy::OnCommitWithDelay)
            .try_into()?;
        let searcher = reader.searcher();
        let query_parser =
            QueryParser::for_index(&self.index, vec![self.f_title, self.f_body, self.f_tags]);
        let query = query_parser.parse_query(query_str)?;
        let snippet_gen = SnippetGenerator::create(&searcher, &*query, self.f_body)?;

        let top_docs = searcher.search(&query, &TopDocs::with_limit(limit))?;
        let mut out = Vec::with_capacity(top_docs.len());
        for (score, doc_addr) in top_docs {
            let retrieved: TantivyDocument = searcher.doc(doc_addr)?;
            let id = retrieved
                .get_first(self.f_id)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let snippet = snippet_gen.snippet_from_doc(&retrieved).to_html();
            out.push((id, score, snippet));
        }
        Ok(out)
    }
}
