## A manual install

Get the asset for the machine from the release of the sha you want, check it, and put it in place. From GitHub
(`release = "github"`):

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin   # or drover-x86_64-unknown-linux-gnu
gh release download "$t" -R <owner>/<repo> -p "$a" -p SHA256SUMS
grep " $a\$" SHA256SUMS | shasum -a 256 -c -
b=~/.local/share/drover/bin; mkdir -p "$b"; chmod 755 "$a" && mv "$a" "$b/drover.new" && mv "$b/drover.new" "$b/drover"
```

From a local release (`release = "local"`), the release folder `<forge_path's parent>/releases/<fleet>/<tag>/`
(herdsman: `~/forge/releases/herdsman/<tag>/`). On the main host, copy from it:

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin; d=~/forge/releases/<fleet>/$t
cp "$d/$a" "$d/SHA256SUMS" .
```

On another host, read it over ssh from the main host (the double quotes keep `~` for the main host's shell):

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin   # or drover-x86_64-unknown-linux-gnu
d="~/forge/releases/<fleet>/$t"
ssh <main-host> "cat $d/$a" > "$a" && ssh <main-host> "cat $d/SHA256SUMS" > SHA256SUMS
```

Then check it and put it in place, as above (the `grep … | shasum -a 256 -c -` and `b=…` lines).

Switching the main host from a locally signed build to the Developer ID build asks once per Keychain item to allow
the new signature.
