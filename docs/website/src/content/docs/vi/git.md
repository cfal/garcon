---
title: "Git và worktree"
description: "Xem lại diff và lịch sử, stage từng dòng hoặc đoạn thay đổi, quản lý worktree và commit thay đổi trên đúng máy tính."
---

Hãy kiểm tra trạng thái kho mã nguồn, không chỉ đọc tóm tắt của tác nhân. Các chế độ xem Git chạy trên trình thực thi và bản checkout đã chọn, dùng cấu hình Git và thông tin xác thực của tài khoản đó.

## Kiểm tra và so sánh {#inspect-and-compare}

Mở Git cạnh cuộc trò chuyện. Xác nhận đúng máy tính, thư mục và nhánh. Kiểm tra các tệp đã stage, chưa stage và chưa theo dõi, rồi mở diff liên quan. Dùng chế độ xem lịch sử hoặc so sánh để xem một khoảng revision thay vì chỉ nhìn cây làm việc.

Giao diện bao gồm trạng thái kho, nhánh, lịch sử, so sánh, blame, đồ thị và trạng thái xung đột. Tùy chọn so sánh được giữ lại theo từng cuộc trò chuyện khi phù hợp. Hãy làm mới sau các thay đổi từ bên ngoài trước khi hành động dựa trên một diff đã cũ.

## Stage chính xác {#stage-precisely}

Stage từng dòng, đoạn thay đổi, tệp hoặc thư mục. Hãy kiểm tra riêng kết quả đã stage: một tệp vừa có thay đổi đã stage vừa có thay đổi chưa stage không có nghĩa là mọi chỉnh sửa của nó sẽ được commit. Bỏ stage các thay đổi ngoài ý muốn trước khi viết commit.

Chạy các bài kiểm thử trọng điểm của dự án trong terminal và xem đầu ra của chúng. Một thông báo màu xanh trong cuộc trò chuyện không thay thế được việc kiểm tra kết quả thật. Giữ nguyên các thay đổi do người dùng viết nằm ngoài tác vụ của tác nhân.

## Commit và push {#commit-and-push}

Dùng chế độ xem Commit để xem lại tập đã stage và nhập thông điệp có ý nghĩa. Tính năng tùy chọn tạo thông điệp commit dùng mô hình và trình thực thi được cấu hình trong **Cài đặt > Máy chủ > Tự động hóa**. Vị trí thực thi của nó độc lập với trình thực thi Git của kho mã nguồn.

Cấu hình danh tính Git, thông tin xác thực SSH/HTTPS và quyền truy cập remote trên máy tính chứa kho hoặc bên trong container của nó. Việc push dùng các thông tin xác thực đó, không phải đăng nhập trình duyệt của bạn. Hãy xem lại cẩn thận các thao tác phá hủy như bỏ thay đổi hoặc revert; dừng tác nhân không hoàn tác được commit.

## Worktree và công việc đồng thời {#worktrees-and-concurrent-work}

Dùng Git worktree riêng khi hai tác nhân có thể cùng sửa những tệp trùng nhau. Chọn đúng worktree trong Cuộc trò chuyện mới hoặc bộ chọn đích. Chỉ fork cuộc trò chuyện thôi không tạo worktree và không sao chép tệp chưa commit.

Nhánh, stash, remote, worktree và xung đột vẫn là các thao tác trên kho. Trên máy từ xa, mất đường truyền bulk có thể ảnh hưởng đến việc đọc Git trong khi điều khiển cuộc trò chuyện vẫn kết nối. Hãy kiểm tra trạng thái kết nối của trình thực thi trước khi coi một lần làm mới thất bại là diff trống.

Để đọc các pull request đang mở của cùng bản checkout, xem [pull request](/vi/pull-requests/).
