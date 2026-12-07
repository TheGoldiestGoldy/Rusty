// SPDX-License-Identifier: GPL-3.0-or-later
use std::{collections::BTreeMap, env, fmt::Write, fs, path::Path};
use syn::{Expr, Lit, visit::Visit};

struct HelpCalls<'a> {
    constants: &'a BTreeMap<String, String>,
    output: &'a mut String,
    regions: &'a mut String,
}

impl HelpCalls<'_> {
    // Collect authored alternatives without evaluating live UI state or
    // indexing user filenames, plug-in errors, meter levels, etc.
    fn text(&self, expr: &Expr) -> Vec<String> {
        match expr {
            Expr::Lit(expr) => match &expr.lit {
                Lit::Str(text) => vec![text.value()],
                _ => Vec::new(),
            },
            Expr::Path(expr) => expr
                .path
                .get_ident()
                .and_then(|name| self.constants.get(&name.to_string()))
                .cloned()
                .into_iter()
                .collect(),
            Expr::Block(expr) => self.tail(&expr.block),
            Expr::If(expr) => {
                let mut values = self.tail(&expr.then_branch);
                if let Some((_, alternative)) = &expr.else_branch {
                    values.extend(self.text(alternative));
                }
                values
            }
            Expr::Match(expr) => expr
                .arms
                .iter()
                .flat_map(|arm| self.text(&arm.body))
                .collect(),
            Expr::Macro(expr) if expr.mac.path.is_ident("format") => {
                let parser = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
                let args = expr.mac.parse_body_with(parser).expect("format! arguments");
                args.first()
                    .into_iter()
                    .flat_map(|expr| self.text(expr))
                    .map(|template| {
                        // Keep the explanation readable when the live value
                        // is missing, without exposing Rust format syntax.
                        let mut text = String::new();
                        for part in template.split('}') {
                            if let Some((literal, field)) = part.split_once('{') {
                                text.push_str(literal);
                                let name = field.split(':').next().unwrap_or_default();
                                if name.starts_with(char::is_alphabetic) {
                                    write!(text, "[{}]", name.replace('_', " ")).unwrap();
                                } else {
                                    text.push('…');
                                }
                            } else {
                                text.push_str(part);
                            }
                        }
                        text.trim_start_matches(['…', ' ', '·', '.', ','])
                            .to_owned()
                    })
                    .collect()
            }
            Expr::MethodCall(expr)
                if matches!(
                    expr.method.to_string().as_str(),
                    "to_string" | "to_owned" | "into"
                ) =>
            {
                self.text(&expr.receiver)
            }
            Expr::Reference(expr) => self.text(&expr.expr),
            _ => Vec::new(),
        }
    }

    fn tail(&self, block: &syn::Block) -> Vec<String> {
        block_tail(block).map_or_else(Vec::new, |expr| self.text(expr))
    }

    fn write_pairs(&mut self, title: &Expr, body: &Expr, region: bool) {
        // Two branches controlled by the same condition describe the same
        // widget state. Pair corresponding arms before extracting strings.
        if let (Expr::If(title), Expr::If(body)) = (title, body)
            && title.cond == body.cond
        {
            if let (Some(title), Some(body)) = (
                block_tail(&title.then_branch),
                block_tail(&body.then_branch),
            ) {
                self.write_pairs(title, body, region);
            }
            if let (Some((_, title)), Some((_, body))) = (&title.else_branch, &body.else_branch) {
                self.write_pairs(title, body, region);
            }
            return;
        }
        let titles = self.text(title);
        let bodies = self.text(body);
        let output = if region {
            &mut self.regions
        } else {
            &mut self.output
        };
        for title in titles {
            for body in &bodies {
                if !title.trim().is_empty() && !body.trim().is_empty() {
                    writeln!(*output, "({title:?}, {body:?}),").unwrap();
                }
            }
        }
    }
}

fn block_tail(block: &syn::Block) -> Option<&Expr> {
    match block.stmts.last() {
        Some(syn::Stmt::Expr(expr, None)) => Some(expr),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for HelpCalls<'_> {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        // Settings controls are indexed by their actual destinations. The
        // zero-argument SettingsSection::help is a metadata accessor.
        if call.method == "help" && call.args.len() == 2 {
            let mut args = call.args.iter();
            self.write_pairs(args.next().unwrap(), args.next().unwrap(), false);
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let name = match call.func.as_ref() {
            Expr::Path(path) => path.path.get_ident().map(ToString::to_string),
            _ => None,
        };
        // These helpers construct their .help() text from widget arguments.
        // Read their callers to recover the authored text and skip live values.
        let positions = match name.as_deref() {
            Some("help_at") => Some((2, 3)),
            Some("eg_device_knob" | "eg_hz_knob" | "eg_choice_knob") => Some((2, 7)),
            Some("eg_mapped_knob") => Some((2, 8)),
            Some("eg_choice_keys") => Some((5, 6)),
            Some("eg_flag_key") => Some((4, 5)),
            _ => None,
        };
        if let Some((title, body)) = positions
            && let (Some(title), Some(body)) = (call.args.get(title), call.args.get(body))
        {
            self.write_pairs(title, body, true);
        }
        syn::visit::visit_expr_call(self, call);
    }
}

#[derive(Default)]
struct StringConstants(BTreeMap<String, String>);

impl<'ast> Visit<'ast> for StringConstants {
    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if let Expr::Lit(expr) = item.expr.as_ref()
            && let Lit::Str(value) = &expr.lit
        {
            self.0.insert(item.ident.to_string(), value.value());
        }
    }
}

fn plain_html(html: &str) -> String {
    let mut text = String::new();
    let mut pieces = html.split('<');
    text.push_str(pieces.next().unwrap_or_default());
    for piece in pieces {
        if let Some((tag, following)) = piece.split_once('>') {
            if tag == "br" || tag == "br/" {
                text.push(' ');
            }
            text.push_str(following);
        }
    }
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn manual_entries(html: &str) -> String {
    let mut output = String::from("&[\n");
    // The manual uses page sections. A heading owns the first paragraph
    // before the next heading of any level, and within the same page.
    for page in html.split("<section").skip(1) {
        let page = page.split("</section>").next().unwrap_or_default();
        let mut headings = page
            .match_indices("<h")
            .filter(|(index, _)| matches!(page.as_bytes().get(index + 2), Some(b'1'..=b'6')))
            .map(|(index, _)| index)
            .peekable();
        while let Some(start) = headings.next() {
            let end = headings.peek().copied().unwrap_or(page.len());
            let heading = &page[start..end];
            let level = heading.as_bytes()[2] as char;
            let Some((name, content)) = heading.split_once(&format!("</h{level}>")) else {
                continue;
            };
            let title = plain_html(name);
            let body = content
                .match_indices("<p")
                .find_map(|(index, _)| {
                    let paragraph = &content[index + 2..];
                    if !paragraph.starts_with([' ', '>']) {
                        return None;
                    }
                    let (_, paragraph) = paragraph.split_once('>')?;
                    Some(plain_html(paragraph.split_once("</p>")?.0))
                })
                .unwrap_or_default();
            if !title.is_empty() {
                writeln!(output, "({title:?}, {body:?}),").unwrap();
            }
        }
    }
    output.push_str("]\n");
    output
}

pub fn generate(root: &Path) {
    let src = root.join("src");
    println!("cargo:rerun-if-changed={}", src.display());
    let mut paths: Vec<_> = fs::read_dir(src)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    paths.sort();
    let files: Vec<_> = paths
        .iter()
        .map(|path| {
            syn::parse_file(&fs::read_to_string(path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        })
        .collect();
    let mut constants = StringConstants::default();
    for file in &files {
        constants.visit_file(file);
    }
    let mut generated = String::from("&[\n");
    let mut regions = String::from("&[\n");
    for (file, path) in files.iter().zip(&paths) {
        writeln!(
            generated,
            "// {}",
            path.file_name().unwrap().to_string_lossy()
        )
        .unwrap();
        HelpCalls {
            constants: &constants.0,
            output: &mut generated,
            regions: &mut regions,
        }
        .visit_file(file);
    }
    generated.push_str("]\n");
    regions.push_str("]\n");
    let out = env::var_os("OUT_DIR").unwrap();
    let out = Path::new(&out);
    fs::write(out.join("hover_help_index.rs"), generated).unwrap();
    fs::write(out.join("region_help_index.rs"), regions).unwrap();
    let manual = root.join("../../site/manual/index.html");
    println!("cargo:rerun-if-changed={}", manual.display());
    fs::write(
        out.join("manual_index.rs"),
        manual_entries(&fs::read_to_string(manual).unwrap()),
    )
    .unwrap();
}
