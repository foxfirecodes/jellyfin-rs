#!/usr/bin/perl
use strict;
use warnings;

# Patch the exact Jellyfin Web 12.4 assets shipped by Docker. Keep the original
# asset URLs working for open tabs and publish the changed assets under new URLs.
chdir($ARGV[0]) or die "Open Web assets: $!\n";

sub read_asset {
    my ($path) = @_;
    open my $file, '<:raw', $path or die "Read $path: $!\n";
    local $/;
    return <$file>;
}

sub store_asset {
    my ($path, $content) = @_;
    open my $file, '>:raw', $path or die "Write $path: $!\n";
    print {$file} $content or die "Write $path: $!\n";
    close $file or die "Close $path: $!\n";
}

sub replace_once {
    my ($content, $before, $after, $label) = @_;
    my $start = index($$content, $before);
    die "Web patch anchor changed: $label\n"
        if $start < 0 || index($$content, $before, $start + length($before)) >= 0;
    substr($$content, $start, length($before)) = $after;
}

sub versioned_asset {
    my ($stem, $suffix, $content) = @_;
    my $temporary = "$stem.home-patch";
    store_asset($temporary, $content);
    open my $sha, '-|', 'sha256sum', '--', $temporary or die "Run sha256sum: $!\n";
    my $line = <$sha>;
    close $sha or die "Hash $temporary failed\n";
    my ($hash) = $line =~ /^([a-f0-9]{20})[a-f0-9]{44} /;
    die "Invalid hash for $temporary\n" unless $hash;
    rename $temporary, "$stem.$hash.$suffix" or die "Version $stem: $!\n";
    return $hash;
}

my $card_hash = '6e0d24a422fbdfb729e0';
my $home_hash = '1932a6d52e2f813f2205';
my $cards = read_asset("24468.$card_hash.chunk.js");
my $home = read_asset("65126.$home_hash.chunk.js");
my $runtime = read_asset('runtime.bundle.js');
my $index = read_asset('index.html');

# Only Home episode cards get this selection. Images keep the item ID and type
# that own them, including the series poster when it is the only fallback.
my $episode_image = <<'JAVASCRIPT';
"Episode" === g.Type && "home" === I.context ? function () {
    var tags = g.ImageTags || {};
    if (!I.inheritThumb && !I.homeSeriesArtOnly) {
        if (tags.Thumb && (I.preferThumb || !tags.Primary)) {
            P = a.y.Thumb; O = tags.Thumb; return;
        }
        if (g.BackdropImageTags && g.BackdropImageTags.length && (I.preferThumb || !tags.Primary)) {
            P = a.y.Backdrop; O = g.BackdropImageTags[0]; w = !!I.preferThumb; return;
        }
        if (tags.Primary) {
            P = a.y.Primary; O = tags.Primary; b = S && A ? S / A : void 0;
            w = !!I.preferThumb && I.showTitle !== false;
            B = !!(A && D && Math.abs(A - D) / D <= .2); return;
        }
    }
    if (g.SeriesId && g.SeriesThumbImageTag) {
        P = a.y.Thumb; O = g.SeriesThumbImageTag; M = g.SeriesId;
    } else if (g.ParentThumbItemId && g.ParentThumbImageTag) {
        P = a.y.Thumb; O = g.ParentThumbImageTag; M = g.ParentThumbItemId;
    } else if (g.ParentBackdropItemId && g.ParentBackdropImageTags && g.ParentBackdropImageTags.length) {
        P = a.y.Backdrop; O = g.ParentBackdropImageTags[0]; M = g.ParentBackdropItemId;
    } else if (g.SeriesId && g.SeriesPrimaryImageTag) {
        P = a.y.Primary; O = g.SeriesPrimaryImageTag; M = g.SeriesId;
    }
}() : (
JAVASCRIPT
replace_once(\$cards, 'k="Episode"===g.Type&&null!=D&&D>1;if(',
    'k="Episode"===g.Type&&null!=D&&D>1;if((' . $episode_image, 'card image selection');
replace_once(\$cards, ',M||(M=g.Id),f&&M&&O&&P)',
    ')),M||(M=g.Id),f&&M&&O&&P)', 'card image URL owner');

# Resume and Next Up already pass the preference as inheritThumb. Pass it
# separately to Recently Added so other card types keep their existing options.
replace_once(\$home, 'h={enableOverflow:!0};switch(c)',
    'h={enableOverflow:!0,homeSeriesArtOnly:!a.useEpisodeImagesInNextUpAndResume()};switch(c)',
    'Home section options');
replace_once(\$home, 'preferParentPoster:!0,showUnplayedIndicator:!1',
    'preferParentPoster:!0,homeSeriesArtOnly:a.homeSeriesArtOnly,showUnplayedIndicator:!1',
    'Recently Added card options');

my $new_card = versioned_asset('24468', 'chunk.js', $cards);
my $new_home = versioned_asset('65126', 'chunk.js', $home);
replace_once(\$runtime, "24468:\"$card_hash\"", "24468:\"$new_card\"", 'card chunk URL');
replace_once(\$runtime, "65126:\"$home_hash\"", "65126:\"$new_home\"", 'Home chunk URL');
my $new_runtime = versioned_asset('runtime', 'bundle.js', $runtime);
replace_once(\$index, 'src="runtime.bundle.js?c4b2af8a2931aff1f2de"',
    "src=\"runtime.$new_runtime.bundle.js\"", 'runtime script URL');
store_asset('index.html', $index);
