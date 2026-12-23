#!/bin/sh
# Creates a small git repository with a slowdown hidden in its history.
#
#   demo/make-demo-repo.sh [DIR]      default: ./slower-demo
#
# work.sh prints a sales report. Halfway through the history a commit starts
# searching the whole catalog for every order; a later one makes that search
# stop at the first match. The time is spent on real work, not on sleep.
set -eu

dir=${1:-slower-demo}
if [ -e "$dir" ]; then
    echo "$dir already exists" >&2
    exit 1
fi
mkdir -p "$dir"
cd "$dir"
git init -q -b main
git config user.name "Demo Dev"
git config user.email "demo@example.com"
git config commit.gpgsign false
git config core.hooksPath /dev/null
mkdir lib docs

n=0
commit() {
    # One commit a day at a fixed time, so the hashes are the same every time.
    day=$((1767603600 + n * 86400)) # 2026-01-05 09:00 UTC
    n=$((n + 1))
    git add -A
    GIT_AUTHOR_DATE="$day +0000" GIT_COMMITTER_DATE="$day +0000" \
        git commit -q -m "$1"
}

# note FILE LINE MESSAGE: a commit that does not affect the speed.
note() {
    echo "$2" >>"$1"
    commit "$3"
}

cat >work.sh <<'EOF'
#!/bin/sh
# Prints the sales report.
cd "$(dirname "$0")" && awk -f lib/report.awk
EOF
chmod +x work.sh
cat >lib/report.awk <<'EOF'
BEGIN {
    for (i = 1; i <= 300000; i++) {
        item = "item" (i * 7919) % 400
        sold[item]++
        total[item] += (i * 31) % 97
    }
    for (item in sold) sum += total[item]
    print "total sales:", sum
}
EOF
echo "# Sales report" >README.md
commit "Print a sales report"
git tag v1.0.0

note README.md "Run ./work.sh to print it." "Explain how to run the report"
note docs/fields.md "item: catalog name" "Document the item field"
note docs/fields.md "total: whole euros" "Document the total field"
note .editorconfig "root = true" "Add editorconfig"
note README.md "Needs a POSIX shell and awk." "List requirements"
note CHANGELOG.md "- First release" "Start a changelog"
note docs/faq.md "Q: Which currency? A: Euros." "Add a FAQ"
note .editorconfig "[*]" "Apply editorconfig to all files"
note .editorconfig "indent_size = 4" "Indent with four spaces"
note docs/faq.md "Q: Refunds? A: Not included." "Answer the refunds question"
note CHANGELOG.md "- Docs for every field" "Update changelog"
note README.md "Totals are not rounded." "Mention rounding"
note docs/style.md "Keep lines under 80 columns." "Add a style guide"
note .gitignore "*.out" "Ignore report output"
note docs/fields.md "sold: number of orders" "Document the sold field"
note README.md "See docs/ for details." "Link to the docs"

cat >lib/catalog.awk <<'EOF'
# Loads the catalog and checks that an item is in it.
function load_catalog(    i) {
    for (i = 0; i < 400; i++) catalog[i] = "item" i
}
function in_catalog(item,    i, found) {
    for (i = 0; i < 24; i++)
        if (catalog[(item_id(item) + i) % 400] == item) found = 1
    return found
}
function item_id(item) { return substr(item, 5) + 0 }
EOF
cat >lib/report.awk <<'EOF'
BEGIN {
    load_catalog()
    for (i = 1; i <= 300000; i++) {
        item = "item" (i * 7919) % 400
        if (i % 4 == 0 && !in_catalog(item)) continue
        sold[item]++
        total[item] += (i * 31) % 97
    }
    for (item in sold) sum += total[item]
    print "total sales:", sum
}
EOF
sed 's|awk -f|awk -f lib/catalog.awk -f|' work.sh >work.tmp
cat work.tmp >work.sh
rm work.tmp
echo "- Orders are checked against the catalog" >>CHANGELOG.md
commit "Check orders against the catalog"

note docs/faq.md "Q: Unknown items? A: Skipped." "Explain unknown items"
note README.md "Unknown items are left out." "Mention skipped items"
note docs/style.md "Sentence case in headings." "Extend the style guide"
note .editorconfig "insert_final_newline = true" "Require a final newline"
note CHANGELOG.md "- Style guide" "Update changelog"
note docs/fields.md "catalog: 400 items" "Document the catalog size"
note docs/faq.md "Q: Exports? A: Not yet." "Answer the exports question"
note .gitignore "*.tmp" "Ignore temporary files"
note README.md "Questions? See docs/faq.md." "Link to the FAQ"
note docs/style.md "One sentence per line." "One sentence per line"

sed 's/== item) found = 1/== item) { found = 1; if (i > 8) break }/
     s/i < 24/i < 10/' lib/catalog.awk >catalog.tmp
mv catalog.tmp lib/catalog.awk
echo "- Faster catalog check" >>CHANGELOG.md
commit "Search less of the catalog per order"

note docs/faq.md "Q: Speed? A: Under a second." "Answer the speed question"
note README.md "MIT licensed." "State the license"
note docs/fields.md "sum: all totals" "Document the sum"
note .gitignore ".DS_Store" "Ignore .DS_Store"
note docs/style.md "Prefer short words." "Prefer short words"
note CHANGELOG.md "- Version 1.1" "Update changelog for 1.1"
note README.md "Current version: 1.1" "Bump version to 1.1"

echo "Created $dir with $n commits. Try:"
echo "  cd $dir && slower --since v1.0.0 -- ./work.sh"
