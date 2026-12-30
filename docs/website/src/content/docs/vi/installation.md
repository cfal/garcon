---
title: "Cài đặt"
description: "Cài Garcon trên Linux x86-64 hoặc macOS trên Apple Silicon, từ mã nguồn hoặc bằng Docker, chuẩn bị mount dự án và thông tin xác thực tác nhân, đồng thời giữ bản build của bộ điều khiển và worker đồng bộ."
---

Hãy cài bộ điều khiển trước. Chỉ thêm trình thực thi khi bạn cần kho mã nguồn, thông tin xác thực hoặc sức mạnh tính toán của một máy tính khác. Bộ điều khiển và các worker nên chạy cùng một commit Garcon.

Sau lần chạy đầu tiên, hãy [cho Garcon khởi động cùng phiên đăng nhập](/vi/services/) bằng systemd, LaunchAgent của macOS hoặc Task Scheduler trên Windows.

## Linux và macOS {#linux-and-macos}

<span id="linux-x86-64"></span>

Dùng trình cài đặt trên Linux x86-64 hoặc macOS chạy Apple Silicon. Trên các máy Mac Intel, hãy [build từ mã nguồn](#source-installation). Trên Linux arm64, hãy dùng [Docker](#docker) hoặc [build từ mã nguồn](#source-installation).

Bộ điều khiển, trình thực thi và CLI là các chương trình Rust gốc. Bạn chỉ cần Rust và Bun để build Garcon từ mã nguồn.

Cài riêng Git và các CLI tác nhân bạn định dùng. Tính năng Push trong Bàn làm việc cần Git 2.29 trở lên. Để dùng pull request, hãy cài và xác thực GitHub CLI (`gh`). Hãy đăng nhập dưới tài khoản chạy Garcon. Thay `~/repos` bằng một thư mục có sẵn chứa các dự án của bạn.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

Trình cài đặt chọn bản đóng gói ổn định mới nhất và liên kết `garcon-controller`, `garcon-executor` cùng `garcon-cli` vào `~/.local/bin`. Hãy thêm thư mục đó vào profile shell của bạn cho các phiên sau.

Trình cài đặt dùng `curl` và `tar`. Trên Linux, nó phát hiện musl bằng `ldd`, mặc định dùng glibc và kiểm tra bản tải xuống bằng `sha256sum`. Trên Apple Silicon, nó chọn `darwin-arm64` và kiểm tra bản tải xuống bằng `shasum` của hệ thống. Nên dùng trình cài đặt trên macOS vì Gatekeeper có thể chặn các tệp nhị phân tải qua trình duyệt mà không có chữ ký notarization của Apple.

Để cài thủ công, hãy tải [bản đóng gói phát hành](https://github.com/cfal/garcon/releases), giữ các nội dung bên trong cùng nhau và chạy `bin/garcon-controller` từ thư mục đã giải nén.

Bộ điều khiển phục vụ không gian làm việc tại `http://127.0.0.1:8080` và lưu cấu hình trong `~/.garcon` theo mặc định. Bộ điều khiển khởi chạy trình thực thi nằm cùng thư mục để xử lý công việc trên Local. Tiếp tục với [thiết lập tài khoản](/vi/getting-started/#install-and-start).

## Cài từ mã nguồn {#source-installation}

Cài Git, Bun, bộ công cụ C, tar và [rustup](https://rustup.rs/). Bản checkout ghim phiên bản bộ công cụ Rust. Hãy build ứng dụng web và các tệp nhị phân gốc từ cùng một revision.

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

Hãy cài CLI tác nhân và bộ công cụ dự án trên mọi máy tính nơi chúng sẽ chạy. Đặt các tệp thực thi của chúng trên `PATH` của tài khoản dịch vụ. Giữ `garcon-web.tar` ở thư mục gốc của checkout và trình thực thi đặt cạnh bộ điều khiển.

## Docker {#docker}

Garcon xuất bản `ghcr.io/cfal/garcon:main` cho Linux amd64 và arm64. Image bao gồm các CLI tác nhân được hỗ trợ, `garcon-cli`, Git, SSH và GitHub CLI. Từ một checkout Garcon, tạo `.env` cạnh `docker-compose.yml`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

Image được xuất bản dùng UID/GID 1000. Thư mục dự án phải tồn tại sẵn và tài khoản đó phải truy cập được. Nó xuất hiện bên trong container dưới dạng `/projects`; hãy dùng đường dẫn trong container này trong Cuộc trò chuyện mới, không phải đường dẫn trên máy chủ.

Địa chỉ bind mặc định trên máy chủ là loopback. Chỉ đặt `GARCON_HOST_ADDRESS=0.0.0.0` khi bạn thực sự muốn truy cập từ thiết bị khác, và hãy bảo vệ kết nối bằng xác thực cùng HTTPS.

## Bộ công cụ và lưu trữ dữ liệu lâu dài {#toolchains-and-persistence}

Các tác nhân trong container không thể dùng runtime chỉ được cài trên máy chủ. Hãy thêm công cụ ngôn ngữ vào một image kế thừa. Để dùng một UID/GID không phải root khác, hãy build cục bộ với `GARCON_UID` và `GARCON_GID`, đồng thời để `GARCON_IMAGE` không được đặt.

Compose dùng các named volume cho dữ liệu bộ điều khiển, cài đặt/lịch sử gốc của tác nhân, cấu hình Git, kỹ năng và trạng thái SSH. `docker compose down` giữ lại chúng; `down -v` xóa chúng. Hãy giữ volume của trình thực thi tách biệt với volume của bộ điều khiển và dùng một project Compose riêng cho mỗi worker.

Cấu hình danh tính Git và quyền truy cập GitHub bên trong môi trường thực thi:

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## Cập nhật {#updates}

[Trình cài đặt cho Linux x86-64 và macOS trên Apple Silicon](#linux-and-macos) cài bản phát hành ổn định mới nhất. Để thử [bản thử nghiệm Canary (prerelease)](https://github.com/cfal/garcon/releases/tag/canary) liên tục cập nhật, hãy chạy

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Các tệp của Canary được thay thế tại chỗ. Hãy sao lưu trước, chạy lại trình cài đặt cho kênh bạn chọn trên từng máy tính và khởi động lại Garcon. Chạy lại lệnh cho bản ổn định để quay về bản ổn định.

Để triển khai Docker lặp lại được nhất quán, hãy ghim bộ điều khiển và trình thực thi vào cùng tag image `sha-<full commit SHA>`. Nâng cấp và khởi động lại chúng cùng nhau; chỉ khớp phiên bản gói thôi chưa bảo đảm tương thích giao thức. Xem [sao lưu và nâng cấp](/vi/backups/) và [thiết lập trình thực thi từ xa](/vi/executors/connect/).
