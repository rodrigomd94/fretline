// A read-only catalog for Fretline. Clients never supply filesystem paths.
package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"syscall"
	"time"
)

type song struct {
	ID    string `json:"id"`
	Title string `json:"title"`
	Chart string `json:"chart"`
	Audio string `json:"audio"`
}

type stemSpec struct {
	isCrowd    bool
	candidates []string
}

var stemSpecs = func() []stemSpec {
	stems := strings.Fields("song guitar rhythm bass keys drums drums_1 drums_2 drums_3 drums_4 vocals vocals_1 vocals_2 crowd")
	formats := strings.Fields("opus ogg mp3 wav flac")
	specs := make([]stemSpec, len(stems))
	for i, s := range stems {
		cands := make([]string, len(formats))
		for j, ext := range formats {
			cands[j] = s + "." + ext
		}
		specs[i] = stemSpec{isCrowd: s == "crowd", candidates: cands}
	}
	return specs
}()

func mix(ctx context.Context, root string, files []string, cache string) (string, error) {
	h := sha256.New()
	for _, p := range files {
		info, err := os.Stat(p)
		if err != nil {
			return "", err
		}
		rel, err := filepath.Rel(root, p)
		if err != nil {
			rel = p
		}
		fmt.Fprintf(h, "%s\x00%d:%d\n", filepath.ToSlash(rel), info.Size(), info.ModTime().UnixNano())
	}
	out := filepath.Join(cache, hex.EncodeToString(h.Sum(nil))+".opus")
	if info, err := os.Stat(out); err == nil && info.Mode().IsRegular() && info.Size() > 0 {
		return out, nil
	}
	tmp, err := os.CreateTemp(cache, "mix-*.opus")
	if err != nil {
		return "", err
	}
	tmpName := tmp.Name()
	tmp.Close()
	defer os.Remove(tmpName)
	args := []string{"-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-vn", "-sn"}
	var graph strings.Builder
	for i, p := range files {
		args = append(args, "-protocol_whitelist", "file", "-threads", "1", "-i", p)
		fmt.Fprintf(&graph, "[%d:a:0]aresample=48000,aformat=channel_layouts=stereo[s%d];", i, i)
	}
	for i := range files {
		fmt.Fprintf(&graph, "[s%d]", i)
	}
	fmt.Fprintf(&graph, "amix=inputs=%d:duration=longest:normalize=0[a]", len(files))
	args = append(args, "-filter_threads", "1", "-filter_complex", graph.String(), "-map", "[a]", "-c:a", "libopus", "-b:a", "160k", tmpName)
	cmd := exec.CommandContext(ctx, "ffmpeg", args...)
	cmd.Stderr = os.Stderr
	if err := cmd.Run(); err != nil {
		return "", err
	}
	return out, os.Rename(tmpName, out)
}

func readMeta(path string, scanBuf []byte) (name, artist string) {
	if path == "" || strings.EqualFold(filepath.Ext(path), ".mid") {
		return "", ""
	}
	f, err := os.Open(path)
	if err != nil {
		return "", ""
	}
	defer f.Close()
	sc := bufio.NewScanner(io.LimitReader(f, 1<<20))
	sc.Buffer(scanBuf, 1<<20)
	inSong := false
	for sc.Scan() {
		line := strings.TrimSpace(strings.TrimPrefix(sc.Text(), "\ufeff"))
		if strings.HasPrefix(line, "[") {
			if inSong {
				break
			}
			inSong = strings.EqualFold(line, "[Song]")
			continue
		}
		k, v, ok := strings.Cut(line, "=")
		if !inSong || !ok {
			continue
		}
		v = strings.Trim(strings.TrimSpace(v), "\"")
		if v == "" {
			continue
		}
		switch strings.ToLower(strings.TrimSpace(k)) {
		case "name":
			name = v
		case "artist":
			artist = v
		}
	}
	return name, artist
}

// song.ini takes precedence over chart metadata; reading it first lets us skip
// opening notes.chart for the common case where both fields are already set.
func title(dir, ini, chart string, scanBuf []byte) string {
	name, artist := readMeta(ini, scanBuf)
	if name == "" || artist == "" {
		cName, cArtist := readMeta(chart, scanBuf)
		if name == "" {
			name = cName
		}
		if artist == "" {
			artist = cArtist
		}
	}
	if name == "" {
		name = filepath.Base(dir)
	}
	if artist != "" {
		return artist + " — " + name
	}
	return name
}

type discoveredSong struct {
	dir   string
	rel   string
	title string
	chart string
	audio []string
}

func library(ctx context.Context, root, cache string, jobs int) (http.Handler, int, error) {
	info, err := os.Stat(root)
	if err != nil {
		return nil, 0, err
	}
	if !info.IsDir() {
		return nil, 0, fmt.Errorf("not a directory: %s", root)
	}
	if jobs < 1 {
		jobs = 1
	}

	var found []discoveredSong
	scanBuf := make([]byte, 0, 16*1024)
	var walk func(dir string) error
	walk = func(dir string) error {
		if err := ctx.Err(); err != nil {
			return err
		}
		entries, err := os.ReadDir(dir)
		if err != nil {
			log.Printf("warning: skipping %s: %v", dir, err)
			return nil
		}
		files := make(map[string]string, len(entries))
		var subdirs []string
		for _, entry := range entries {
			if entry.IsDir() {
				subdirs = append(subdirs, filepath.Join(dir, entry.Name()))
			} else if entry.Type().IsRegular() {
				files[strings.ToLower(entry.Name())] = filepath.Join(dir, entry.Name())
			}
		}
		chart := files["notes.chart"]
		if chart == "" {
			chart = files["notes.mid"]
		}
		if chart != "" {
			var audio []string
			for _, spec := range stemSpecs {
				for _, cand := range spec.candidates {
					if file := files[cand]; file != "" {
						if !spec.isCrowd || len(audio) > 0 {
							audio = append(audio, file)
						}
						break
					}
				}
			}
			if len(audio) > 0 {
				rel, err := filepath.Rel(root, dir)
				if err != nil {
					return err
				}
				found = append(found, discoveredSong{
					dir:   dir,
					rel:   filepath.ToSlash(rel),
					title: title(dir, files["song.ini"], chart, scanBuf),
					chart: chart,
					audio: audio,
				})
			}
		}
		for _, sub := range subdirs {
			if err := walk(sub); err != nil {
				return err
			}
		}
		return nil
	}
	if err := walk(root); err != nil {
		return nil, 0, err
	}

	needsMix := false
	for _, d := range found {
		if len(d.audio) > 1 {
			needsMix = true
			break
		}
	}
	if needsMix {
		if err := os.MkdirAll(cache, 0700); err != nil {
			return nil, 0, err
		}
	}

	resolvedAudio := make([]string, len(found))
	var wg sync.WaitGroup
	sem := make(chan struct{}, jobs)
	for i, d := range found {
		if len(d.audio) == 1 {
			resolvedAudio[i] = d.audio[0]
			continue
		}
		wg.Add(1)
		sem <- struct{}{}
		go func(idx int, item discoveredSong) {
			defer wg.Done()
			defer func() { <-sem }()
			mixed, err := mix(ctx, root, item.audio, cache)
			if err != nil {
				if !errors.Is(err, context.Canceled) {
					log.Printf("warning: skipping %s: mix failed: %v", item.dir, err)
				}
				return
			}
			resolvedAudio[idx] = mixed
		}(i, d)
	}
	wg.Wait()
	if err := ctx.Err(); err != nil {
		return nil, 0, err
	}

	assets := make(map[string]string, len(found)*2)
	list := make([]song, 0, len(found))
	for i, d := range found {
		file := resolvedAudio[i]
		if file == "" {
			continue
		}
		sum := sha256.Sum256([]byte(d.rel))
		s := song{
			ID:    hex.EncodeToString(sum[:16]),
			Title: d.title,
			Chart: strings.ToLower(filepath.Ext(d.chart)[1:]),
			Audio: strings.ToLower(filepath.Ext(file)[1:]),
		}
		list = append(list, s)
		base := "/v1/songs/" + s.ID + "/"
		assets[base+"notes."+s.Chart] = d.chart
		assets[base+"audio."+s.Audio] = file
	}
	sort.SliceStable(list, func(i, j int) bool {
		return strings.ToLower(list[i].Title) < strings.ToLower(list[j].Title)
	})
	catalog, err := json.Marshal(list)
	if err != nil {
		return nil, 0, err
	}
	indexedAt := time.Now()
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			w.Header().Set("Allow", "GET, HEAD")
			http.Error(w, "read only", http.StatusMethodNotAllowed)
			return
		}
		if r.URL.Path == "/v1/catalog.json" {
			w.Header().Set("Content-Type", "application/json")
			http.ServeContent(w, r, "catalog.json", indexedAt, bytes.NewReader(catalog))
			return
		}
		p, ok := assets[r.URL.Path]
		if !ok {
			http.NotFound(w, r)
			return
		}
		http.ServeFile(w, r, p)
	}), len(list), nil
}

func main() {
	defaultJobs := runtime.NumCPU()
	if defaultJobs > 4 {
		defaultJobs = 4
	}
	root := flag.String("songs", "", "unpacked song library")
	cache := flag.String("cache", "./fretline-mixes", "server-side mixed audio cache")
	addr := flag.String("listen", "127.0.0.1:8787", "HTTP listen address")
	jobs := flag.Int("jobs", defaultJobs, "max concurrent ffmpeg stem mixes during indexing")
	flag.Parse()
	if *root == "" {
		flag.Usage()
		os.Exit(2)
	}
	abs, err := filepath.Abs(*root)
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	log.Print("Indexing charts and preparing multi-stem mixes…")
	handler, n, err := library(ctx, abs, *cache, *jobs)
	if err != nil {
		log.Fatal(err)
	}
	// Release temporary indexing allocations promptly on low-RAM SBCs.
	runtime.GC()

	srv := &http.Server{
		Addr:              *addr,
		Handler:           handler,
		ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout:       60 * time.Second,
	}
	go func() {
		<-ctx.Done()
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		_ = srv.Shutdown(shutdownCtx)
	}()

	log.Printf("Serving %d songs on %s", n, *addr)
	if err := srv.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		log.Fatal(err)
	}
}
