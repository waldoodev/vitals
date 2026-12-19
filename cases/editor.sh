# A command that opens an editor and waits for someone to type in it:
# `git commit` with no -m, run in the background in a throwaway repo.
dir=$(mktemp -d)
cd "$dir" || exit 1
git init -q .
echo "committing..."
git -c user.name=case -c user.email=case@example.com commit --allow-empty
echo "committed"
